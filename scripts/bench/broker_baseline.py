"""Broker baseline: one message at a time through Redpanda, producer to consumer.

Measures the floor of the "event transit" stage (no engine involved) inside the compose
network. Usage: docker compose run --rm --entrypoint python feed-simulator /bench/broker_baseline.py
"""

import os
import statistics
import time
import uuid

from confluent_kafka import Consumer, Producer, TopicPartition

BROKERS = os.environ.get("BROKERS", "redpanda:9092")
TOPIC = "simulator.heartbeat"
MESSAGES = int(os.environ.get("MESSAGES", "2000"))
GAP_S = float(os.environ.get("GAP_S", "0.002"))

producer = Producer(
    {
        "bootstrap.servers": BROKERS,
        "linger.ms": 0,
        "socket.nagle.disable": True,
        "enable.idempotence": True,
        "acks": "all",
    }
)
key = str(uuid.uuid4()).encode()
producer.produce(TOPIC, key=key, value=b"warm-up")
producer.flush(10)
partition = None
metadata = producer.list_topics(TOPIC, timeout=10).topics[TOPIC]
consumer = Consumer(
    {
        "bootstrap.servers": BROKERS,
        "group.id": f"baseline-{uuid.uuid4()}",
        "fetch.wait.max.ms": 10,
        "socket.nagle.disable": True,
        "enable.auto.commit": False,
    }
)
consumer.assign([TopicPartition(TOPIC, p, -1) for p in metadata.partitions])  # -1 = end
time.sleep(1)
latencies = []
for _ in range(MESSAGES):
    sent = time.time_ns()
    producer.produce(TOPIC, key=key, value=str(sent).encode())
    producer.poll(0)
    while True:
        msg = consumer.poll(1.0)
        if msg is not None and msg.error() is None and msg.key() == key:
            latencies.append((time.time_ns() - int(msg.value())) / 1e6)
            break
    time.sleep(GAP_S)
producer.flush(10)
consumer.close()
latencies.sort()
q = lambda p: latencies[min(len(latencies) - 1, int(p * len(latencies)))]  # noqa: E731
print(
    {
        "messages": len(latencies),
        "p50_ms": round(q(0.5), 3),
        "p90_ms": round(q(0.9), 3),
        "p99_ms": round(q(0.99), 3),
        "max_ms": round(latencies[-1], 3),
        "mean_ms": round(statistics.fmean(latencies), 3),
    }
)
