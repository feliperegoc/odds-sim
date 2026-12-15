# ADR 0012 – Apostas, risco e liquidação

- **Status:** proposto (aguardando aprovação do desenho da Fase 7)
- **Data:** 2026-12-13

## Contexto

A Fase 7 aceita apostas, controla a exposição e liquida no fim do jogo (regras 8, 9 e 10 do `HANDOFF.md`). O aceite é um jogo simulado completo com todas as apostas liquidadas e relatório batendo com o ledger, e o k6 com 500 apostas/s sem erros. A diretriz permanente é priorizar desempenho (ADR 0009).

O que já existe e pesa no desenho:

- contratos `Bet`, `BetDecision` e `Settlement` (`proto/oddsim/v1/bet.proto` e `settlement.proto`) e os tópicos `bets.placed` e `bets.decisions`, particionados por `match_id`;
- no Postgres, `clients` já guarda `odds_tolerance`, `live_bet_delay_ms`, `max_stake_minor`, `exposure_cap_minor` e a moeda; `bettors.stake_factor` existe; `bets` tem a máquina de estados; `ledger_entries` é só de inclusão e confere o saldo zero de cada transação no commit (migrações 000001 a 000004);
- **ninguém grava partidas, mercados nem apostadores no Postgres**, e `bets` aponta para essas tabelas;
- o feed já traz o que a liquidação precisa: escalação (`LINEUP_ANNOUNCED`), substituições, gols com autor, apito final e abandono (`ABANDONED`);
- o motor fecha os mercados no apito final (`CLOSED`) e descarta partidas sem mensagem há 3 h (ocorrência 18);
- a margem por cliente é aplicada na saída pela API (`services/distribution-api/src/margin.rs`) a partir da probabilidade justa publicada pelo motor;
- **o motor só precifica a partir do `KICK_OFF`**, e o gerador emite escalação e início no mesmo minuto 0: hoje não existe preço antes do jogo (`services/pricing-engine/src/book.rs`, `feed_simulator/domain/simulator.py`);
- o estado de mercado do motor é **um por partida**, não por mercado, e no `ABANDONED` ele leva a partida a `VOIDED`, estado final (`crates/live-control/src/lib.rs`);
- a ocorrência 25 pede que o risco confira o estado do mercado pelo próprio `markets.control` (e `prices.updates`, ocorrência 29), sem depender do livro da API.

**Decisão do usuário (2026-12-13):** o sportsbook recebe a decisão **na mesma chamada** (`POST /bets` espera a decisão), e não depois pelo WebSocket.

## Abordagens consideradas

| Abordagem                                                     | Como funciona                                                                                                                                      | Por que sim ou não                                                                                                                                                                                                 |
| ------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **A. Serviço de risco em Rust, ligado por Kafka (escolhida)** | A API recebe, publica `Bet` em `bets.placed` e espera o `BetDecision` em `bets.decisions`; o `risk-settlement` decide, grava no Postgres e liquida | É o desenho do manifesto (`system.yaml`) e dos contratos da Fase 1. O risco tem o próprio estado por partida, lido dos mesmos tópicos, e escala por partição como o motor. Rust pela diretriz de desempenho        |
| B. Risco dentro da API                                        | A API decide com o livro que já tem em memória                                                                                                     | Sem um salto de Kafka, mas cada instância da API teria a sua exposição (o teto deixaria de valer com duas instâncias), o ledger ficaria no processo dos WebSockets e a ocorrência 25 já pede outra fonte de estado |
| C. Serviço de risco em Python                                 | Igual à A, em Python                                                                                                                               | Mais perto do ML (ADR 0006), mas 500 apostas/s com atraso de 3 s, exposição e escrita no Postgres disputam o GIL; o ML roda fora do caminho da aposta e não precisa estar no mesmo processo                        |

## Decisão (proposta)

### 1. Entrada da aposta na API

- `POST /bets` com o token do cliente (pelo Envoy, com o mesmo limite por cliente). Corpo em JSON: `bet_id` (UUID gerado pelo cliente, que serve de chave de idempotência), `bettor_ref` (referência do apostador no sportsbook), `match_id`, mercado (`market`, `line`, `player_id`), `selection_id`, `requested_odds`, `stake_minor` e `currency`.
- A API valida o formato (catálogo do cliente, moeda do cliente, stake positivo, odd > 1), publica `Bet` em `bets.placed` com chave `match_id` e espera o `BetDecision` do mesmo `bet_id`. Ela lê `bets.decisions` de todas as partições, sem grupo de consumidores (como `prices.updates`), e entrega a decisão a quem espera por um mapa `bet_id → canal`.
- Resposta `200` com a decisão (aceita com a odd aceita, ou recusada com o motivo e o stake máximo do momento). A espera máxima é o atraso ao vivo do cliente mais 2 s; se estourar, `202` com `status: PENDING` e o cliente consulta `GET /bets/{bet_id}`, que lê o Postgres.
- Reenvio do mesmo `bet_id` devolve a mesma decisão (o risco não decide duas vezes; ver item 6). `bet_id` repetido com conteúdo diferente é recusado como `INVALID_REQUEST`.
- `is_live` não vem do cliente: o risco decide pelo estado da partida.
- A rota entra na OpenAPI (`docs/api/openapi.json`), conferida na CI.

### 2. Serviço `services/risk-settlement` (Rust)

- tokio, rdkafka e `tokio-postgres` com pool. Lê `bets.placed`, `markets.control`, `prices.updates` e `match.events` num grupo de consumidores só (`risk-settlement`). Como os quatro tópicos têm 6 partições com a mesma chave, o atribuidor por faixa entrega a cada instância as mesmas partições de todos eles: a partida inteira fica numa instância. Localmente roda uma instância.
- Estado em memória por partida: placar, minuto, quem entrou em campo, situação (antes do jogo, ao vivo, encerrada, abandonada), estado de cada mercado com um contador de suspensões, e a última probabilidade justa e odd de cada seleção.
- **Partida do serviço (reinício):** relê o Postgres (apostas abertas, para a exposição) e relê `match.events`, `markets.control` e `prices.updates` das últimas 3 h (como a API faz com `match.events`, ADR 0011 item 3a) para remontar placar, quem jogou, a linha do tempo de estados e os preços. Nada fica guardado à parte; o custo é a releitura, medida no teste de reinício.
- O offset de `bets.placed` só é confirmado depois que a decisão está gravada e publicada. Uma aposta que estava no atraso quando o serviço caiu é lida de novo e decidida pela linha do tempo remontada (item 3), e a API do cliente que ainda espera recebe a decisão; se ele já tiver recebido `PENDING`, consulta `GET /bets/{bet_id}`.
- Memória: 192 MB, como os outros serviços em Rust (ADR 0001).

### 3. Decisão da aposta (regra 8)

1. Recusa imediata (`INVALID_REQUEST`) se a partida ou a seleção não existem no estado do risco, ou se o mercado não está no catálogo do cliente.
2. Mercado `CLOSED`, `SETTLED` ou `VOIDED` → `MARKET_NOT_OPEN`; `SUSPENDED` → `MARKET_SUSPENDED`.
3. **Antes do jogo:** decide na hora. **Ao vivo:** espera `live_bet_delay_ms` do cliente (padrão 3 s) a partir do recebimento. O risco guarda, por partida, a **linha do tempo dos estados** (cada transição com a hora do comando), e não só o estado atual.
4. **Prazo e atraso de leitura:** no fim da espera, o risco só decide depois de ter lido `markets.control` e `prices.updates` da partição da partida até a marca d'água alta tomada no fim do prazo. Assim, uma suspensão publicada dentro do intervalo nunca escapa por atraso do consumidor. As marcas são buscadas uma vez por partição a cada rodada de decisões, não por aposta.
5. Se a partida saiu de aberta em qualquer momento entre o recebimento e o prazo, ou não está aberta agora → `MARKET_SUSPENDED`. A checagem é pela linha do tempo, então vale igual depois de um reinício.
6. **Odd:** a odd atual do cliente é recalculada da probabilidade justa com a margem e o método dele (o código de margem sai da API para um crate comum, `crates/client-pricing`). Se a odd atual caiu mais que `odds_tolerance` em relação à pedida → `ODDS_CHANGED`. Se não, aceita por `min(pedida, atual)`: odd que subiu não é dada de graça, e odd que caiu dentro da tolerância é aceita pela atual.
7. **Stake:** acima do limite dinâmico (item 4) → `STAKE_LIMIT_EXCEEDED`, com o limite em `max_stake_minor`.
8. Aceita: grava a aposta e o lançamento do ledger numa transação (item 6) e **só depois** publica a decisão. Recusada: grava a aposta como `REJECTED` e publica.

### 4. Exposição e limites (regra 9)

- **Exposição** de uma seleção, por cliente: o que a casa perde se a seleção vencer, `Σ stake × (odd − 1)` das apostas abertas nela, sem compensar com as outras seleções do mercado. É conservador, simples de explicar e mantido em memória a cada aceite e liquidação.
- **Teto:** `clients.exposure_cap_minor` vale por seleção e por cliente.
- **Limite dinâmico:** `limite = max_stake_minor × fator_do_apostador × queda(exposição / teto)`. A queda é 1 até metade do teto, cai em linha reta até 0 no teto, e é 0 acima dele. Uma aposta não pode levar a exposição acima do teto.
- O limite que valia na decisão volta no `BetDecision.max_stake_minor`, aceita ou recusada.

### 5. CLV e fator de stake (regra 9) e classificação por ML (ADR 0006)

- **Odd de fechamento:** para aposta antes do jogo, a probabilidade justa da seleção no último preço antes do início; ao vivo, a do primeiro preço depois de 60 s da aceitação (ou o último antes de o mercado sair de aberto, se for antes). O valor é guardado em `bets.closing_odds` como odd justa (`1 / p`).
- **CLV** = `odd_aceita × p_fechamento − 1` (valor esperado da aposta pelo preço de fechamento).
- **Fator de stake:** média do CLV das últimas 50 apostas do apostador, encolhida para zero com poucas apostas (`n / (n + 10)`); `fator = clamp(1 − 4 × clv_médio, 0,1, 1,5)`. Quem bate o fechamento perde limite; quem perde para ele ganha. Gravado em `bettors.stake_factor` e usado no limite (item 4).
- **ML (7.5):** um job em Python treina um LightGBM no histórico de apostas (CLV, momento da aposta em relação aos eventos, stake, mercado) para separar apostadores profissionais, com rótulos conhecidos porque os apostadores falsos nascem com perfil. Ele compara com a regra do CLV no MLflow (precisão e recall). Se o ML vencer, grava `bettors.ml_factor` (migração nova, padrão 1; 0,5 para quem classificar como profissional) e o limite passa a usar `stake_factor × ml_factor`; se perder, `ml_factor` fica em 1. Fica fora do caminho da aposta: o risco lê os dois fatores do apostador junto, com cache em memória.
- **Apostadores falsos:** um gerador de apostas (`services/bettor-simulator`, Python) com perfis recreativo (aleatório) e profissional (aposta quando a odd do cliente passa da probabilidade justa de um modelo melhor informado). Ele alimenta o `make e2e` e o treino; o k6 cuida só da carga.

### 6. Postgres e ledger (regra 10)

- O risco cria as linhas que faltam: `matches` no primeiro evento da partida, `markets` na primeira aposta do mercado e `bettors` na primeira aposta de cada `(client_id, bettor_ref)`.
- **Contas:** o sportsbook guarda o dinheiro do apostador, e a plataforma B2B registra as apostas dele. `BETTOR_WALLET` espelha o apostador e pode ficar negativa (não há checagem de saldo nem depósito); `OPEN_STAKES` guarda o stake das apostas abertas; `HOUSE` é o resultado da casa.

  | Evento                           | Lançamentos (soma zero)                                        |
  | -------------------------------- | -------------------------------------------------------------- |
  | Aposta aceita (`BET_PLACED`)     | carteira −stake; abertas +stake                                |
  | Ganha (`BET_WON`)                | abertas −stake; casa −(pagamento − stake); carteira +pagamento |
  | Perdida (`BET_LOST`)             | abertas −stake; casa +stake                                    |
  | Push ou anulada (`BET_REFUNDED`) | abertas −stake; carteira +stake                                |

- **Pagamento** = `floor(stake × odd_aceita)` em unidades menores. O arredondamento fica com a casa e está na tabela de cenários.
- **Idempotência:** `bets.id = bet_id` é a chave; repetição lê a decisão gravada. A liquidação só muda apostas em `ACCEPTED`, com `UPDATE ... WHERE status = 'ACCEPTED'` na mesma transação dos lançamentos. Rodar de novo não lança duas vezes.
- **Vazão:** as escritas de decisão são agrupadas (até 64 apostas ou 5 ms por transação), uma transação por aposta dentro do lote para que uma falha não derrube as outras.

### 7. Liquidação (regra 10)

- **Fim normal (`FULL_TIME`):** cada aposta aberta vira ganha, perdida ou push pelo placar final. Handicap asiático de linha inteira empatado é push; linhas de meio gol não têm push (as linhas são de meio em meio gol, de −1,5 a +1,5; não há linhas de quarto).
- **Prop de jogador:** anulada (`PLAYER_DID_NOT_PLAY`) se o jogador não estava na escalação nem entrou por substituição; senão, ganha se marcou.
- **Abandono (`ABANDONED`):** apostas em mercados já decididos liquidam pelo que aconteceu (mais de 0,5 com um gol feito, ambas marcam com as duas marcando, prop com o jogador tendo marcado); as demais são anuladas (`MATCH_ABANDONED`). O estado da partida no Kafka continua o do motor (`VOIDED`, um por partida, regra 5); o resultado de cada aposta é por aposta. Na tabela `markets` do Postgres, que é por mercado, o risco leva o mercado decidido a `CLOSED → SETTLED` e o não decidido a `VOIDED`, dentro das transições que o gatilho já permite.
- **Partida descartada por inatividade (ocorrência 18):** decisão do usuário em 2026-12-15: sem mensagem do feed por 3 h (o mesmo TTL do motor), o risco trata como abandono pela regra acima, com o próprio temporizador (o motor descarta a partida sem publicar nada) e publica `VOIDED` em `markets.control`.
- Depois de liquidar, o risco publica `Settlement` de cada aposta num tópico novo, `bets.settlements` (chave `match_id`). No fim normal, publica `SETTLED` em `markets.control` com origem `risk-settlement` (a partida já está em `CLOSED`); no abandono, a partida já está em `VOIDED` pelo motor e não há comando novo.

### 8. Relatório e testes

- **Relatório de liquidação** (`make settlement-report MATCH=<id>`): apostas por resultado, stakes, pagamentos e resultado da casa, conferidos com as somas do ledger da partida; termina com erro se não baterem.
- **Testes:** tabela de cenários de liquidação (ganha, perde, push no handicap, abandono com mercado decidido e não decidido, prop de jogador que não entrou, arredondamento); propriedade de que o ledger sempre fecha em zero para qualquer sequência de apostas e liquidações; propriedade de que aposta com suspensão dentro do atraso é sempre recusada (inclusive com o consumidor atrasado); idempotência do `bet_id` e da liquidação; exposição e limite dinâmico.
- **`make e2e`:** uma partida com o gerador de apostas, todas as apostas liquidadas e relatório conferido com o ledger.
- **k6 `bets-500`:** 500 apostas/s por 60 s, pelo gateway, metade antes do jogo e metade ao vivo; zero erros (recusa por regra não é erro; erro é falha de HTTP, decisão faltando ou `PENDING`). Registra o p99 da decisão antes do jogo e o atraso real das apostas ao vivo.

### 9. Contratos

- `Bet.bettor_id` leva a referência do apostador no sportsbook (o campo já é texto e pseudônimo); o risco a traduz para o UUID de `bettors` por `(client_id, bettor_id)`. A API não consulta o Postgres no caminho da aposta. `BetDecision` ganha `client_id` (para o relatório e a auditoria). Campo novo, sem quebrar.
- Tópico `bets.settlements` (6 partições, `delete`) em `scripts/create-topics.sh`.
- `buf lint` e `buf breaking` a cada mudança.

## Decisões do usuário sobre o que estava em aberto (2026-12-15)

1. **Período antes do jogo: sim.** O gerador ganha uma janela antes do jogo (`--pre-match-s`, com a escalação no início dela) e o motor precifica a partir da escalação, com a partida ainda sem começar (`pricing-core` já tem `is_pre_match`). Muda o gerador (Fase 2) e o motor (Fases 4 e 5), com os testes deles (ocorrência 36).
2. **Partida descartada por inatividade: é abandono.** Sem mensagem do feed por 3 h, o risco aplica a regra de abandono do item 7, com o próprio temporizador, e publica `VOIDED` em `markets.control`.

## Consequências

- O caminho da aposta ao vivo tem pelo menos 3 s por regra; antes do jogo, o custo é API → Kafka → risco → Postgres → Kafka → API, medido no k6.
- A margem por cliente passa a ser código comum de API e risco: os dois calculam a mesma odd.
- O ledger não controla saldo do apostador; isso é do sportsbook. O que a plataforma garante é que cada aposta está lançada e que tudo soma zero.
- O risco depende do `markets.control` e de `prices.updates`; se ficar atrasado, as apostas ao vivo esperam (item 3.4), nunca decidem com estado velho.

## Alternativas descartadas

- **Decisão depois, pelo WebSocket:** descartada pelo usuário (2026-12-13).
- **Exposição compensada entre seleções do mercado:** mais fiel ao livro real, mas mais difícil de explicar e de testar; pode entrar depois sem mudar contratos.
- **Checagem de saldo do apostador:** em B2B o saldo é do sportsbook.
- **CLV pela odd do fim do jogo para apostas ao vivo:** no fim do jogo a odd vai para 1 ou para o infinito, e o CLV deixaria de medir habilidade.
