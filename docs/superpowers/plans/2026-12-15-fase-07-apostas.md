# Fase 7 – Apostas, risco e liquidação: plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** aceitar apostas pela API com resposta na mesma chamada, decidir no serviço `risk-settlement` (regras 8 e 9), lançar tudo num ledger que fecha em zero e liquidar no fim do jogo (regra 10).

**Architecture:** a API publica `Bet` em `bets.placed` e espera o `BetDecision` de `bets.decisions`. O `risk-settlement` (Rust) lê `bets.placed`, `markets.control`, `prices.updates` e `match.events` num grupo só, mantém o estado por partida com a linha do tempo de estados, grava aposta e ledger no Postgres antes de publicar a decisão, e liquida em `FULL_TIME`, `ABANDONED` ou 3 h sem feed.

**Tech Stack:** Rust (tokio, rdkafka 0.40, tokio-postgres 0.7, axum 0.8, utoipa 5, proptest), Python 3.12 (uv, pytest, hypothesis, LightGBM, MLflow), k6, Protobuf com buf.

**Spec:** `docs/adr/0012-apostas-risco-e-liquidacao.md` (decisões do usuário de 2026-12-13 e 2026-12-15). Roteiro: `docs/ESTADO-ATUAL.md`, passos 7.2 a 7.13.

## Global Constraints

- Código, nomes e commits em inglês; README, ADR e mensagens ao usuário em português.
- Mensagens entre serviços só em Protobuf de `proto/`; `make proto`, `make proto-lint` e `make proto-breaking` a cada mudança.
- Dinheiro em unidades menores (`i64`); pagamento = `floor(stake × odd_aceita)`.
- Atraso ao vivo padrão 3 s (`clients.live_bet_delay_ms`); espera máxima da API = atraso do cliente + 2 s.
- Limite dinâmico: `max_stake_minor × stake_factor × ml_factor × queda(exposição / teto)`; queda = 1 até 0,5, linear até 0 em 1,0, 0 acima.
- Fator de stake: `clamp(1 − 4 × clv_médio_encolhido, 0,1, 1,5)`, média das últimas 50 apostas, encolhimento `n / (n + 10)`.
- Fechamento ao vivo: primeiro preço depois de 60 s da aceitação, ou o último antes de a partida sair de aberta.
- Inatividade: 3 h sem mensagem do feed = abandono (`RISK_IDLE_MATCH_TTL_S`, padrão 10800).
- Memória do `risk-settlement`: 192 MB. Toda imagem em amd64 e arm64 (`make check-images`).
- Bug achado: primeiro o teste que falha. Nada é dado como pronto sem a saída real dos comandos.
- A cada passo, atualizar `docs/ESTADO-ATUAL.md` no mesmo commit, commit na `fase-07-apostas` e push.

## Review Focus

1. **Suspensão publicada no último milissegundo do atraso, com o risco atrasado na leitura:** a aposta é recusada (teste na Task 6).
2. **Mesmo `bet_id` reenviado durante a espera, depois da decisão ou com corpo diferente:** a mesma decisão, ou `INVALID_REQUEST` se o corpo mudou; nunca duas apostas (testes nas Tasks 6 e 7).
3. **Risco reinicia com uma aposta ao vivo no meio do atraso:** a aposta é decidida depois do reinício pela linha do tempo remontada, e `GET /bets/{id}` mostra a decisão (teste na Task 5).
4. **Liquidação rodando duas vezes (reinício no meio, `FULL_TIME` repetido):** nenhum lançamento em dobro e o ledger fecha em zero (teste na Task 8).
5. **Aposta em seleção retirada (abaixo de 0,4%) ou em mercado fora do catálogo do cliente:** recusada como `INVALID_REQUEST`, sem lançamento (teste na Task 6).

---

### Task 1: Período antes do jogo no gerador e no motor (passo 7.2, ocorrência 36)

**Files:**

- Modify: `services/feed-simulator/src/feed_simulator/app/config.py` (`pre_match_s: float = Field(default=0.0, ge=0, le=3600)`), `app/cli.py` (`--pre-match-s`), `app/runner.py` (`due_ns_of`)
- Modify: `services/pricing-engine/src/book.rs` (`apply`, ramo `LineupAnnounced`)
- Test: `services/feed-simulator/tests/unit/test_runner.py`, `services/pricing-engine/tests/engine.rs`, `tests/infra/test_pricing_engine.py`

**Interfaces:**

- Produces: as escalações saem no início da corrida; os demais eventos em `start + pre_match_s + clock / speed`. O motor publica um snapshot pré-jogo quando as duas escalações chegaram e a partida não começou. `MatchBook.started` continua sendo o sinal de "ao vivo" e é usado pelo risco na Task 5.

- [ ] **Step 1:** teste `test_lineups_are_published_pre_match_s_before_kick_off` (relógio falso, `speed=10`, `pre_match_s=5`): as duas escalações no instante 0; o `KICK_OFF` em 5 s; um evento de clock 60 em `5 + 60/10 = 11 s`. Teste `test_pre_match_zero_keeps_the_old_schedule`.
- [ ] **Step 2:** `uv run pytest services/feed-simulator/tests/unit/test_runner.py -k pre_match`. Esperado: FAIL.
- [ ] **Step 3:** implementar o deslocamento em `due_ns_of` (com `speed == 0` não há espera) e o campo na configuração e na CLI.
- [ ] **Step 4:** teste Rust `prices_before_kick_off_once_both_lineups_are_known`: depois da segunda escalação, `apply` devolve `Applied::Reprice` e `price` sai com o 1X2 e as props dos dois jogadores; com só uma escalação, `Ignore`; o `KICK_OFF` seguinte não muda probabilidades (delta vazio).
- [ ] **Step 5:** `cargo test -p pricing-engine`. Esperado: FAIL; implementar; PASS.
- [ ] **Step 6:** teste de integração `test_engine_prices_during_the_pre_match_window` (gerador com `--pre-match-s 3`): existe `PriceUpdate` da partida antes do `KICK_OFF`.
- [ ] **Step 7:** `make test`, `make test-infra` e `make e2e`, todos verdes; registrar em `docs/ESTADO-ATUAL.md` (7.2 ✅) e nos ADRs 0004 e 0009 (atualização). Commit `feat(simulator,pricing-engine): price the pre-match window`.

### Task 2: Margem por cliente num crate comum (passo 7.3)

**Files:**

- Create: `crates/client-pricing/` (`Cargo.toml`, `src/lib.rs`, `src/tests.rs` vindo de `services/distribution-api/src/margin/tests.rs`)
- Modify: `Cargo.toml` (workspace), `services/distribution-api/src/margin.rs` (vira `pub use client_pricing::*;` ou é removido, ajustando os `use`), Dockerfiles Rust (copiam todos os membros, ocorrência 26)

**Interfaces:**

- Produces: `client_pricing::{ClientMargin, ClientQuote, price_market(selections: &[&SelectionPrice], client: &ClientMargin) -> Result<Vec<ClientQuote>, PricingError>, group_by_market}` com o mesmo comportamento de hoje.

- [ ] **Step 1:** mover o código e os testes sem mudar nada; `cargo test -p client-pricing -p distribution-api` PASS; `cargo clippy --workspace -- -D warnings` limpo; `make check-images` ok.
- [ ] **Step 2:** atualizar 7.3 no roteiro e commit `refactor: move client margin pricing to a shared crate`.

### Task 3: Contratos e esquema (passo 7.4)

**Files:**

- Modify: `proto/oddsim/v1/bet.proto` (`BetDecision.client_id = 8`; comentário de `Bet.bettor_id`: referência do apostador no sportsbook), `scripts/create-topics.sh` (`bets.settlements:delete`)
- Create: `migrations/postgres/000006_bettor_ml_factor.up.sql` e `.down.sql` (`bettors.ml_factor numeric(6,4) NOT NULL DEFAULT 1 CHECK (ml_factor > 0)`); `migrations/postgres/000007_bet_request_hash.up.sql` e `.down.sql` (`bets.request_hash bytea NOT NULL` para conferir reenvio com corpo diferente)
- Test: `tests/infra/test_postgres.py`, `tests/infra/test_topics.py` (ou o teste de tópicos existente)

- [ ] **Step 1:** testes `test_bettor_ml_factor_defaults_to_one`, `test_bets_settlements_topic_has_six_partitions`; rodar e ver falhar.
- [ ] **Step 2:** implementar; `make proto proto-lint proto-breaking` sem quebra; `make test-infra` PASS.
- [ ] **Step 3:** roteiro 7.4 e commit `feat(contracts): bet decision client, settlements topic, bettor ml factor`.

### Task 4: Domínio do risco, sem I/O (base do passo 7.5)

**Files:**

- Create: `services/risk-settlement/Cargo.toml`, `src/lib.rs`, `src/domain/mod.rs`, `src/domain/match_state.rs`, `src/domain/timeline.rs`, `src/domain/settle.rs`, `src/domain/tests/*.rs`

**Interfaces:**

- Produces:
  - `MatchState::apply_event(&mut self, e: &MatchEvent)`; campos `phase: Phase { PreMatch, Live, Finished, Abandoned }`, `home_goals`, `away_goals`, `played: HashSet<String>` (escalação mais quem entrou), `scorers: HashMap<String, u32>`, `last_seen_ns: i64`.
  - `StateTimeline::push(at_ns: i64, state: MarketState)`; `StateTimeline::open_throughout(from_ns: i64, to_ns: i64) -> bool`.
  - `MatchState::apply_price(&mut self, u: &PriceUpdate)` guarda `SelectionPrice` por `(MarketKey, selection_id)`, com a hora; `price_at(key, at_ns) -> Option<&SelectionPrice>` (para o fechamento).
  - `settle(bet: &OpenBet, state: &MatchState) -> Outcome { Won, Lost, Push, Void(VoidReason), Undecided }`, onde `Undecided` só aparece antes do fim.
- [ ] **Step 1:** tabela de cenários `settlement_table` em `src/domain/tests/settle.rs`, uma linha por caso, com placar, mercado, linha, seleção e resultado: 1X2 casa 2–1 ganha; mais de 2,5 com 1–1 perde; handicap −1,0 casa 2–1 push; handicap −1,5 casa 2–1 perde; ambas marcam "sim" 1–1 ganha; prop de jogador que não jogou → `Void(PlayerDidNotPlay)`; prop de jogador que entrou e marcou → ganha; abandono 1–0 com "mais de 0,5" → ganha; abandono 1–0 com "mais de 2,5" → `Void(MatchAbandoned)`; abandono 1–1 com ambas marcam "sim" → ganha; abandono 0–0 com 1X2 → `Void(MatchAbandoned)`.
- [ ] **Step 2:** testes `open_throughout_is_false_if_any_transition_leaves_open_inside_the_window`, `open_throughout_uses_the_state_in_force_at_the_start`; proptest `a_suspension_inside_the_window_always_closes_it`.
- [ ] **Step 3:** `cargo test -p risk-settlement`. Esperado: FAIL; implementar; PASS.
- [ ] **Step 4:** commit `feat(risk-settlement): match state, state timeline and settlement rules`.

### Task 5: Serviço `risk-settlement`: consumo, reinício e Postgres (passo 7.5)

**Files:**

- Create: `services/risk-settlement/src/main.rs`, `src/config.rs`, `src/kafka.rs`, `src/store.rs` (Postgres), `src/service.rs`, `Dockerfile`, `README.md`
- Modify: `infra/compose*.yaml` (serviço, 192 MB, perfil igual ao da API), `Makefile` (`risk-up`), `.github/workflows/ci.yml` (imagem)
- Test: `tests/infra/test_risk_settlement.py`

**Interfaces:**

- Consumes: Task 4.
- Produces: `Store::upsert_match`, `Store::upsert_market`, `Store::bettor(client_id, bettor_ref) -> BettorRow { id, stake_factor, ml_factor }`, `Store::open_bets() -> Vec<OpenBet>`, `Store::record_decision(&Decision) -> Result<DecisionOutcome>` (`Inserted` ou `AlreadyDecided(BetDecision)`), `Store::settle(bet_id, outcome, payout) -> Result<bool>` (falso se já liquidada). HTTP de operação em `RISK_HTTP_PORT` (padrão 9300): `/health`, `/stats` e `/internal/matches/{match_id}`. Config `RISK_REPLAY_S` (padrão 10800), `RISK_IDLE_MATCH_TTL_S` (10800), `KAFKA_GROUP=risk-settlement`.
- [ ] **Step 1:** teste `test_risk_rebuilds_match_state_after_restart`: gerador com uma partida; matar o risco no meio; ao voltar, `GET /internal/matches/{id}` do risco mostra placar e estado iguais aos do motor.
- [ ] **Step 2:** teste `test_bet_inside_the_delay_is_decided_after_a_restart` (Review Focus 3): publicar um `Bet` ao vivo, matar o risco antes de 3 s, subir de novo; chega um `BetDecision` para o `bet_id` e a linha em `bets` existe uma vez.
- [ ] **Step 3:** rodar e ver falhar; implementar (consumo com `range` assignor, releitura das últimas `RISK_REPLAY_S` por `offsets_for_times`, commit do offset de `bets.placed` só depois de gravar e publicar); PASS.
- [ ] **Step 4:** `make check-images`, `make test-infra`; roteiro 7.5; commit `feat(risk-settlement): consume match topics, rebuild state, write to Postgres`.

### Task 6: Decisão da aposta, exposição e ledger (passo 7.6)

**Files:**

- Create: `services/risk-settlement/src/domain/decide.rs`, `src/domain/exposure.rs`, `src/domain/ledger.rs`, testes em `src/domain/tests/`
- Modify: `src/service.rs` (fila de apostas ao vivo por prazo; marcas d'água por partição a cada rodada)

**Interfaces:**

- Produces:
  - `decide(bet: &Bet, client: &ClientConfig, bettor: &BettorRow, state: &MatchState, exposure: &Exposure, received_ns: i64, now_ns: i64) -> Decision` com `accepted_odds = min(pedida, atual)` e os motivos do contrato.
  - `Exposure::liability(client_id, key) -> i64`, `Exposure::add(client_id, key, stake, odds)`, `Exposure::release(...)`, `dynamic_limit(max_stake, stake_factor, ml_factor, liability, cap) -> i64`.
  - `ledger::entries_for(event: LedgerEvent) -> Vec<Entry>` com os quatro casos do ADR item 6.
- [ ] **Step 1:** testes de `decide`: suspenso agora → `MarketSuspended`; fechado → `MarketNotOpen`; odd caiu 3% com tolerância de 5% → aceita pela atual; caiu 6% → `OddsChanged`; subiu → aceita pela pedida; seleção retirada ou fora do catálogo → `InvalidRequest` (Review Focus 5); stake acima do limite → `StakeLimitExceeded` com o limite em `max_stake_minor`.
- [ ] **Step 2:** proptest `a_bet_with_a_suspension_inside_the_delay_is_always_rejected` (qualquer instante de suspensão dentro de `[recebimento, prazo]`, inclusive o último ms; Review Focus 1); proptest `the_ledger_always_sums_to_zero` (qualquer sequência de aceites e liquidações); testes de `dynamic_limit` em 0, 0,5, 0,75, 1,0 e 1,2 do teto.
- [ ] **Step 3:** teste de integração `test_live_bet_rejected_when_suspended_during_the_delay` (gol forçado como em `make e2e` 1 s depois da aposta) e `test_risk_waits_for_the_high_watermark_before_deciding` (consumidor de controle pausado de propósito: a decisão espera; com o controle lido, recusa).
- [ ] **Step 4:** teste `test_same_bet_id_is_decided_once` (Review Focus 2, lado do risco): dois `Bet` iguais → uma linha, duas decisões iguais publicadas.
- [ ] **Step 5:** rodar e ver falhar; implementar (escritas de decisão em lotes de até 64 apostas ou 5 ms, uma transação por aposta, ADR item 6); PASS; `make test`, `make test-infra`.
- [ ] **Step 6:** roteiro 7.6; commit `feat(risk-settlement): decide bets, track exposure, write the ledger`.

### Task 7: `POST /bets` e `GET /bets/{bet_id}` na API (passo 7.7)

**Files:**

- Create: `services/distribution-api/src/bets.rs` (rota, espera por `bet_id`, consumidor de `bets.decisions` sem grupo)
- Modify: `src/http.rs` (rotas e OpenAPI), `src/main.rs`, `docs/api/openapi.json`, `infra/envoy/` (rota com JWT e o mesmo limite), `tests/load/` nada ainda
- Test: `services/distribution-api/src/bets/tests.rs`, `tests/infra/test_distribution_bets.py`

**Interfaces:**

- Consumes: Tasks 3 e 6.
- Produces: corpo `BetRequest { bet_id, bettor_ref, match_id, market, line, player_id, selection_id, requested_odds, stake_minor, currency }`; resposta `BetResponse { bet_id, status: ACCEPTED|REJECTED|PENDING, reason?, accepted_odds?, max_stake_minor }`. `200` com decisão, `202` com `PENDING`, `400` para formato inválido, `401` sem token.
- [ ] **Step 1:** testes de unidade: o mapa de espera entrega a decisão a quem espera e descarta a que chega sem ninguém esperando; estouro → `PENDING`.
- [ ] **Step 2:** testes de integração: aposta antes do jogo aceita em menos de 1 s; ao vivo leva pelo menos `live_bet_delay_ms`; reenvio do mesmo `bet_id` devolve a mesma decisão, com corpo diferente `INVALID_REQUEST` (Review Focus 2); `GET /bets/{id}` devolve a decisão; pelo gateway sem token → 401.
- [ ] **Step 3:** rodar e ver falhar; implementar; PASS; OpenAPI regenerada e `make docs-check` ok.
- [ ] **Step 4:** roteiro 7.7; commit `feat(distribution-api): place bets and wait for the decision`.

### Task 8: Liquidação no serviço (passo 7.8)

**Files:**

- Modify: `services/risk-settlement/src/service.rs` (gatilhos `FULL_TIME`, `ABANDONED`, temporizador de inatividade), `src/kafka.rs` (`bets.settlements` e `SETTLED` em `markets.control`, origem `risk-settlement`), `src/store.rs` (mercados no Postgres: decididos `CLOSED → SETTLED`, não decididos `VOIDED`)
- Test: `tests/infra/test_settlement.py`

- [ ] **Step 1:** testes de integração: partida completa com apostas de cada linha da tabela da Task 4 → todas liquidadas com o resultado esperado; abandono forçado; partida sem feed com `RISK_IDLE_MATCH_TTL_S=5` tratada como abandono e `VOIDED` publicado; `test_settlement_is_idempotent` (Review Focus 4: reiniciar o risco no meio da liquidação e reenviar `FULL_TIME`; nenhum lançamento a mais e o ledger fecha em zero).
- [ ] **Step 2:** rodar e ver falhar; implementar; PASS.
- [ ] **Step 3:** roteiro 7.8; commit `feat(risk-settlement): settle at full time, on abandonment and on a dead feed`.

### Task 9: CLV e fator de stake (passo 7.9)

**Files:**

- Create: `services/risk-settlement/src/domain/clv.rs`
- Modify: `src/service.rs` (fechamento antes do jogo no `KICK_OFF`; ao vivo 60 s depois da aceitação), `src/store.rs` (`bets.closing_odds`, `bettors.stake_factor`)

**Interfaces:**

- Produces: `clv(accepted_odds: f64, closing_prob: f64) -> f64 = accepted_odds × closing_prob − 1`; `stake_factor(clvs: &[f64]) -> f64` com as constantes das restrições globais.
- [ ] **Step 1:** testes: `clv(2.10, 0.5) == 0.05`; `stake_factor(&[])` é 1; 50 apostas com CLV +0,05 → `1 − 4 × 0,05 × 50/60 ≈ 0,8333`; limites 0,1 e 1,5; integração: aposta antes do jogo ganha `closing_odds` no `KICK_OFF`, ao vivo em 60 s.
- [ ] **Step 2:** rodar e ver falhar; implementar; PASS.
- [ ] **Step 3:** roteiro 7.9; commit `feat(risk-settlement): closing line value and bettor stake factor`.

### Task 10: Gerador de apostas, `make e2e` e relatório de liquidação (passo 7.10)

**Files:**

- Create: `services/bettor-simulator/` (Python, uv; `domain/profiles.py` com `Recreational` e `Sharp`, `app/cli.py`), `scripts/settlement_report.py` (ou subcomando) e alvo `make settlement-report MATCH=<id>`
- Modify: `scripts/e2e.sh` (ou equivalente do `make e2e`), `Makefile`
- Test: `services/bettor-simulator/tests/unit/`, `tests/infra/test_settlement_report.py`

**Interfaces:**

- Produces: perfil `Sharp` aposta quando a odd do cliente passa de `1 / p_modelo` com `p_modelo` vindo do gerador (sabe o estado verdadeiro); `Recreational` aposta ao acaso com stake log-normal. O relatório imprime apostas por resultado, stakes, pagamentos, resultado da casa e a soma do ledger da partida, e sai com código 1 se não baterem.
- [ ] **Step 1:** testes dos perfis (semente fixa → mesma sequência; `Sharp` só aposta com valor esperado positivo); teste do relatório com um ledger adulterado numa base de teste → código 1.
- [ ] **Step 2:** `make e2e` estendido: uma partida com janela antes do jogo, apostas antes e durante, todas liquidadas, relatório conferido.
- [ ] **Step 3:** rodar e ver falhar; implementar; PASS.
- [ ] **Step 4:** roteiro 7.10; commit `feat: bettor simulator, settlement report and e2e with bets`.

### Task 11: Classificação de profissionais por ML (passo 7.11, ADR 0006)

**Files:**

- Create: `services/risk-settlement/ml/` (Python: `features.py`, `train.py`, `publish.py`), alvo `make risk-ml`
- Test: `services/risk-settlement/ml/tests/`

- [ ] **Step 1:** testes: as features de uma aposta (CLV, segundos desde o último evento perigoso, stake relativo ao limite, mercado) saem iguais para a mesma entrada; o job compara LightGBM e a regra do CLV (classe = CLV médio > 0) por precisão e recall no MLflow e só grava `ml_factor` (0,5 para profissional) se o LightGBM vencer nas duas métricas.
- [ ] **Step 2:** rodar e ver falhar; implementar; PASS; rodar `make risk-ml` sobre o histórico do `make e2e` com 20 partidas e registrar o resultado no roteiro (vencedor e métricas reais).
- [ ] **Step 3:** roteiro 7.11; commit `feat(risk): classify sharp bettors with ML against the CLV rule`.

### Task 12: k6 `bets-500` (passo 7.12)

**Files:**

- Create: `tests/load/bets.js`
- Modify: `scripts/load/run.sh` (cenário `bets-500`, gerador com `--pre-match-s` para metade das partidas), `docs/benchmarks/load/`

- [ ] **Step 1:** cenário com taxa de chegada constante de 500 apostas/s por 60 s, pelo gateway, metade antes do jogo e metade ao vivo; limites: zero falhas de HTTP, zero `PENDING`, zero decisões faltando; métricas `bet_decision_ms` por tipo.
- [ ] **Step 2:** `make load SCENARIO=bets-500`; registrar a saída real (erros, p50 e p99 por tipo, memória do risco e do Postgres) no roteiro e no ADR 0012.
- [ ] **Step 3:** roteiro 7.12; commit `test(load): 500 bets per second through the gateway`.

### Task 13: Docs vivos, regras de negócio, PR e checkpoint (passo 7.13)

**Files:**

- Modify: `docs/architecture/system.yaml` (bettor-simulator se virar componente; tópico `bets.settlements`), `docs/regras-de-negocio.md` (regras 8 a 10 com os testes que as cobrem), `docs/PROGRESSO.md` só na aprovação

- [ ] **Step 1:** `make docs`, `make docs-check`, `make lint`, `make test`, `make test-infra`, `make e2e`, `make check-images`; todos verdes com a saída guardada.
- [ ] **Step 2:** PR `fase-07-apostas → main`, CI verde nos 6 jobs.
- [ ] **Step 3:** checkpoint no formato do `HANDOFF.md`, com o relatório de liquidação de um jogo e a saída dos testes; parar até a aprovação.
