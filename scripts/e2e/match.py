"""End-to-end check of one simulated match with a forced goal (make e2e).

Simulates a full match with the feed simulator's model, inserts a home goal at a chosen
minute (outside any penalty or VAR hold), publishes it in real time at SPEED x through
Redpanda and then reads back everything the pricing engine published for the match.
It runs inside the compose network (feed-simulator image), so the event creation time and
the engine timestamps come from the same clock (ADR 0001):

* every goal suspended the match, with the goal as the triggering event;
* market commands follow rule 5 and are numbered 1..n; the last one closes the match;
* price updates are numbered 1..n, start with a snapshot and none is published between a
  suspension and the following reopening;
* the forced goal shows suspend -> repriced snapshot -> reopen, in that order;
* the final score matches the simulation.

Exit code 0 only if every check passes. Needs `make up`, `make train` and the engine.
"""

import argparse
import json
import sys
import time
import urllib.request
import uuid
from dataclasses import replace

from confluent_kafka import Consumer, TopicPartition

from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.domain.events import EventType, MatchEvent, Side
from feed_simulator.domain.rng import Rng
from feed_simulator.domain.simulator import MatchSimulator
from infra_tools import InfraSettings
from oddsim.v1 import common_pb2, market_status_pb2, price_update_pb2

EVENTS, PRICES, CONTROL = "match.events", "prices.updates", "markets.control"
OPEN, SUSPENDED = common_pb2.MARKET_STATE_OPEN, common_pb2.MARKET_STATE_SUSPENDED
CLOSED, SETTLED, VOIDED = (
    common_pb2.MARKET_STATE_CLOSED,
    common_pb2.MARKET_STATE_SETTLED,
    common_pb2.MARKET_STATE_VOIDED,
)
STATE_NAMES = {OPEN: "ABERTO", SUSPENDED: "SUSPENSO", CLOSED: "FECHADO", SETTLED: "LIQUIDADO",
               VOIDED: "ANULADO"}  # fmt: skip


def allowed(source: int, target: int) -> bool:
    """Rule 5 transitions (mirror of live_control::allowed)."""
    pairs = {(OPEN, SUSPENDED), (SUSPENDED, OPEN), (OPEN, CLOSED), (CLOSED, SETTLED)}
    return (source, target) in pairs or (target == VOIDED and source != VOIDED)


def simulate(seed: int, minutes: int) -> list[MatchEvent]:
    league = load_league(DEFAULT_LEAGUE_PATH, minutes if minutes != 90 else None)
    home, away = league.teams[0], league.teams[1]
    match_id = str(uuid.uuid4())
    return MatchSimulator(match_id, home, away, league.rules, Rng(f"e2e:{seed}")).run()


def force_goal(events: list[MatchEvent], minute: int) -> tuple[list[MatchEvent], str]:
    """Inserts a home goal at the first second >= minute with no pending hold."""
    on_pitch: set[str] = set()
    holds = 0
    insert_at, clock = len(events), None
    for index, event in enumerate(events):
        if event.clock_seconds >= minute * 60 and holds == 0 and event.type not in (
            EventType.LINEUP_ANNOUNCED, EventType.KICK_OFF
        ):  # fmt: skip
            insert_at, clock = index, event.clock_seconds
            break
        if event.type == EventType.LINEUP_ANNOUNCED and event.side == Side.HOME:
            on_pitch = set(event.lineup_player_ids)
        elif event.type == EventType.SUBSTITUTION and event.side == Side.HOME:
            on_pitch.discard(event.replaced_player_id)
            on_pitch.add(event.player_id)
        elif event.type == EventType.RED_CARD and event.side == Side.HOME:
            on_pitch.discard(event.player_id)
        elif event.type in (EventType.PENALTY_AWARDED, EventType.VAR_REVIEW_STARTED):
            holds += 1
        elif event.type in (EventType.PENALTY_MISSED, EventType.VAR_REVIEW_ENDED):
            holds -= 1
        elif event.type == EventType.GOAL and holds > 0:
            holds -= 1  # a converted penalty ends its hold
    if clock is None or events[insert_at].type in (EventType.FULL_TIME, EventType.ABANDONED):
        raise SystemExit("no room for the forced goal: choose an earlier MINUTE")
    before = events[insert_at - 1]
    goal = replace(
        before, event_id="", type=EventType.GOAL, side=Side.HOME, clock_seconds=clock,
        home_score=before.home_score + 1, player_id=sorted(on_pitch)[-1],
        replaced_player_id="", lineup_player_ids=(), var_overturned=False,
    )  # fmt: skip
    shifted = [replace(e, home_score=e.home_score + 1) for e in events[insert_at:]]
    merged = [*events[:insert_at], goal, *shifted]
    renumbered = [
        replace(e, sequence=n, event_id=f"{e.match_id}-{n}") for n, e in enumerate(merged, 1)
    ]
    return renumbered, renumbered[insert_at].event_id


def publish(settings: InfraSettings, events: list[MatchEvent], speed: float) -> None:
    publisher = KafkaEventPublisher(
        settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0, "socket.nagle.disable": True}
    )
    started = time.monotonic()
    for event in events:
        due = started + event.clock_seconds / speed
        if (wait := due - time.monotonic()) > 0:
            time.sleep(wait)
        publisher.publish(event, time.time_ns())
    publisher.flush(10)


def ends(settings: InfraSettings, topic: str) -> dict[int, int]:
    consumer = Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers, "group.id": "e2e"})
    offsets = {
        p: consumer.get_watermark_offsets(TopicPartition(topic, p), timeout=10)[1]
        for p in range(settings.topic_partitions)
    }
    consumer.close()
    return offsets


def read(settings: InfraSettings, topic: str, start: dict[int, int], match_id: str,
         message: type, settle_s: float = 3.0) -> list:  # type: ignore[type-arg]  # fmt: skip
    consumer = Consumer(
        {
            "bootstrap.servers": settings.kafka_bootstrap_servers,
            "group.id": f"e2e-{uuid.uuid4()}",
            "enable.auto.commit": False,
        }
    )
    consumer.assign([TopicPartition(topic, p, o) for p, o in start.items()])
    found, quiet_until = [], time.monotonic() + settle_s
    while time.monotonic() < quiet_until:
        for msg in consumer.consume(num_messages=1000, timeout=0.3):
            if msg.error() is None and msg.key() == match_id.encode():
                found.append(message.FromString(msg.value()))  # type: ignore[attr-defined]
                quiet_until = time.monotonic() + settle_s
    consumer.close()
    return found


def ns(stamp: object) -> int:
    return stamp.ToNanoseconds()  # type: ignore[attr-defined, no-any-return]


def check(events: list[MatchEvent], forced_id: str, updates: list, commands: list) -> list[str]:  # type: ignore[type-arg]  # fmt: skip
    failures: list[str] = []
    ours = [c for c in commands if c.origin == "pricing-engine"]
    if [c.sequence for c in ours] != list(range(1, len(ours) + 1)):
        failures.append(f"command sequences not 1..n: {[c.sequence for c in ours]}")
    state = OPEN
    for command in ours:
        if not allowed(state, command.state):
            failures.append(
                f"forbidden transition {STATE_NAMES[state]} -> {STATE_NAMES[command.state]}"
            )
        state = command.state
    final = events[-1]
    expected_last = VOIDED if final.type == EventType.ABANDONED else CLOSED
    if state != expected_last:
        failures.append(f"last state {STATE_NAMES.get(state)} != {STATE_NAMES[expected_last]}")
    suspended_by = {c.triggering_event_id for c in ours if c.state == SUSPENDED}
    penalties = var = 0
    for event in events:
        if event.type == EventType.GOAL:
            # A goal inside a penalty or VAR hold keeps the suspension that is already there.
            if penalties == 0 and var == 0 and event.event_id not in suspended_by:
                failures.append(f"goal {event.event_id} did not suspend")
            penalties = max(0, penalties - 1)
        elif event.type == EventType.PENALTY_AWARDED:
            penalties += 1
        elif event.type == EventType.PENALTY_MISSED:
            penalties = max(0, penalties - 1)
        elif event.type == EventType.VAR_REVIEW_STARTED:
            var += 1
        elif event.type == EventType.VAR_REVIEW_ENDED:
            var = max(0, var - 1)
    if forced_id not in suspended_by:
        failures.append("the forced goal did not suspend the match")
    if [u.sequence for u in updates] != list(range(1, len(updates) + 1)):
        failures.append("price sequences not 1..n")
    if not updates or not updates[0].is_snapshot:
        failures.append("first price update is not a snapshot")
    windows, opened_at = [], None
    for command in ours:
        if command.state == SUSPENDED:
            opened_at = ns(command.changed_at)
        elif command.state == OPEN and opened_at is not None:
            windows.append((opened_at, ns(command.changed_at)))
            opened_at = None
    for update in updates:
        if update.HasField("state_change"):
            continue  # an engine state transition in the price stream, no prices (ADR 0011, 3b)
        at = ns(update.published_at)
        # the reopening snapshot is stamped just before its OPEN command, inside the window
        inside = [w for w in windows if w[0] < at < w[1]]
        if inside and not update.is_snapshot:
            failures.append(f"price {update.sequence} published while suspended")
    if final.type == EventType.FULL_TIME:
        scored = sum(1 for e in events if e.type == EventType.GOAL)
        if final.home_score + final.away_score != scored:
            failures.append("final score does not match the goals")
    return failures


def timeline(forced_id: str, events: list[MatchEvent], updates: list, commands: list) -> None:  # type: ignore[type-arg]  # fmt: skip
    goal = next(e for e in events if e.event_id == forced_id)
    suspend = next(
        c for c in commands if c.triggering_event_id == forced_id and c.state == SUSPENDED
    )
    t0 = ns(suspend.changed_at)
    after = [c for c in commands if c.origin == "pricing-engine" and ns(c.changed_at) > t0]
    reopen = next((c for c in after if c.state == OPEN), None)
    snapshot = next((u for u in updates if ns(u.published_at) >= t0 and u.is_snapshot), None)
    score = f"{goal.home_score}-{goal.away_score}"
    print(f"\ngol forçado aos {goal.clock_seconds // 60}' ({goal.player_id}), {score}:")
    created = (
        ns(snapshot.source_event_created_at)
        if snapshot and snapshot.source_event_id == forced_id
        else None
    )
    if created:
        print(f"  {0.0:8.3f} ms  evento criado no simulador")
    base = created or t0
    print(f"  {(t0 - base) / 1e6:8.3f} ms  SUSPENSO (motivo GOL, comando {suspend.sequence})")
    if snapshot:
        at = (ns(snapshot.published_at) - base) / 1e6
        detail = f"preço {snapshot.sequence}, {len(snapshot.prices)} seleções"
        print(f"  {at:8.3f} ms  snapshot repreçado ({detail})")
    if reopen:
        at = (ns(reopen.changed_at) - base) / 1e6
        print(f"  {at:8.3f} ms  ABERTO (motivo REPRECIFICADO, comando {reopen.sequence})")


def engine_stats(url: str) -> dict:  # type: ignore[type-arg]
    with urllib.request.urlopen(f"{url}/stats", timeout=5) as response:
        return json.load(response)  # type: ignore[no-any-return]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--seed", type=int, default=7)
    parser.add_argument("--speed", type=float, default=60.0, help="x real time")
    parser.add_argument("--minutes", type=int, default=90)
    parser.add_argument("--goal-minute", type=int, default=30)
    parser.add_argument("--engine", default="http://localhost:9100")
    args = parser.parse_args()
    settings = InfraSettings()

    events, forced_id = force_goal(simulate(args.seed, args.minutes), args.goal_minute)
    match_id = events[0].match_id
    print(f"partida {match_id}: {len(events)} eventos, {args.minutes}' a {args.speed:g}x")
    prices0, control0 = ends(settings, PRICES), ends(settings, CONTROL)
    publish(settings, events, args.speed)
    updates = read(settings, PRICES, prices0, match_id, price_update_pb2.PriceUpdate)
    commands = read(settings, CONTROL, control0, match_id, market_status_pb2.MarketStatus, 0.5)

    final = events[-1]
    goals = sum(1 for e in events if e.type == EventType.GOAL)
    ours = [c for c in commands if c.origin == "pricing-engine"]
    print(f"placar final {final.home_score}-{final.away_score} ({final.type.value}), {goals} gols")
    prices = sum(1 for u in updates if not u.HasField("state_change"))
    states = " ".join(STATE_NAMES[c.state] for c in ours)
    extra = len(updates) - prices
    print(f"{prices} atualizações de preço (+{extra} de estado), {len(ours)} comandos:")
    print(f"  {states}")
    timeline(forced_id, events, updates, commands)
    latency = engine_stats(args.engine)["latency"]["event_to_suspend_ms"]
    print(f"\nmotor (desde o último reset): evento→SUSPENSO n={latency['count']} "
          f"p50={latency['p50']:.3f} ms p99={latency['p99']:.3f} ms")  # fmt: skip
    print("trace: Grafana http://localhost:3000 → Explore → Tempo → serviço pricing-engine")

    failures = check(events, forced_id, updates, commands)
    for failure in failures:
        print(f"FALHOU: {failure}")
    print("e2e ok" if not failures else f"e2e falhou ({len(failures)})")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
