# ADR 0010 – Ao vivo e suspensão: máquina de estados dentro do motor

- **Status:** aceito (Fase 5 aprovada com desvio em 2026-12-11)
- **Data:** 2026-12-11

## Contexto

A Fase 5 pede:

- suspender os mercados na hora em eventos de perigo (gol, pênalti, cartão vermelho, VAR) e reabrir só depois da nova precificação (regras 5 e 6);
- publicar os comandos em `markets.control`;
- sobreviver à queda do processador, recuperando o estado a partir do Redpanda.

O handoff pede uma comparação entre Flink, Kafka Streams e o processamento dentro do próprio motor. A diretriz do usuário é **priorizar desempenho**.

## Opções

| Critério                                                                        | Flink (PyFlink ou Java)                        | Kafka Streams (Java)           | **Dentro do motor (Rust)**                          |
| ------------------------------------------------------------------------------- | ---------------------------------------------- | ------------------------------ | --------------------------------------------------- |
| Memória                                                                         | ~2 GB (JobManager + TaskManager; ADR 0001)     | ~300–500 MB (JVM)              | **~0** (mesmo processo; o motor usa ~20 MB)         |
| Saltos pelo broker entre o gol e a suspensão                                    | 2 (evento → Flink → `markets.control` → motor) | 2                              | **0**: a suspensão sai no mesmo passo que lê o gol  |
| Latência acrescentada (medida: 1 salto no Redpanda local tem p99 de 1,1–3,4 ms) | ≥ 2 saltos + tempo do operador                 | ≥ 2 saltos                     | **nenhuma**                                         |
| Janela em que o motor pode publicar odd velha depois do gol                     | sim, até o comando chegar                      | sim                            | **não**: suspender e reprecificar são o mesmo passo |
| Estado e recuperação                                                            | checkpoints do Flink (bom, mas outro sistema)  | changelog em tópico compactado | checkpoint próprio em tópico compactado             |
| Peças a operar                                                                  | cluster Flink + imagem + job                   | serviço JVM                    | **nenhuma nova**                                    |
| Complexidade do código                                                          | baixa no operador, alta na operação            | média                          | média (máquina de estados + checkpoint)             |

## Decisão

1. **A máquina de estados roda dentro do motor**, numa crate pura (`crates/live-control`), testada sem Kafka. O motor continua publicando cada transição em `markets.control`, para a API, o risco e o console. Flink e Kafka Streams ficam fora: custam memória e, pior, acrescentam pelo menos dois saltos pelo broker entre o gol e a suspensão. Isso é tudo o que a meta de 5 ms não comporta.
2. **Estados e transições (regra 5):**
   - ABERTO ⇄ SUSPENSO;
   - ABERTO → FECHADO → LIQUIDADO;
   - ANULADO a partir de qualquer estado que não seja ANULADO.

   Qualquer outra transição é rejeitada. As mesmas regras valem no banco (gatilho da Fase 1).

3. **Motivos de suspensão ("travas"):** a partida só reabre quando todas as travas caem.
   - **Gol e cartão vermelho:** suspendem e reabrem logo depois da nova precificação, no mesmo passo.
   - **Pênalti marcado:** fica suspenso até a cobrança, seja `GOAL` ou `PENALTY_MISSED`.
   - **VAR:** fica suspenso de `VAR_REVIEW_STARTED` até `VAR_REVIEW_ENDED`.
   - **Trader:** suspende e reabre pelo `markets.control`, com origem diferente da do motor.
4. **Ordem no caminho crítico:** o comando de suspensão é publicado **antes** do cálculo. Com isso, o tempo até suspender não inclui o cálculo. O motor mede o tempo do gol até a suspensão confirmada pelo broker num histograma próprio. Todo evento de perigo e toda reabertura geram um trace, sem amostragem, com os spans `suspend`, `price` e `market.suspended`. Este último cobre a janela inteira, da suspensão à reabertura.
5. **Fim e abandono:**
   - **`FULL_TIME`:** fecha os mercados. Se a partida estiver suspensa, primeiro reabre só o estado, sem publicar odds, e depois fecha. Assim a regra de transição é respeitada.
   - **`ABANDONED`:** anula.
6. **Recuperação:**
   - **Checkpoint:** em cada `checkpoint_interval_ms` (padrão 1 s), o motor grava um checkpoint por partição de eventos no tópico compactado `engine.checkpoints`, com o estado de cada partida e o próximo offset. As partições são gravadas uma por vez, em rodízio, e só se mudaram. Gravar as 6 de uma vez parava a thread crítica por 205 a 408 µs.
   - **Partidas abandonadas pelo feed:** uma partida sem nenhum evento por `idle_match_ttl_s` (padrão 3 h) sai da memória e do checkpoint. Sem isso, partidas que nunca terminam voltariam a cada reinício.
   - **Ao reiniciar:** restaura as partidas e reprocessa `match.events` a partir dos offsets salvos.
   - **Primeira publicação depois de restaurar:** é sempre um snapshot. A entrega é pelo menos uma vez: um evento entre o último checkpoint e a queda pode gerar uma atualização com número já visto, e o snapshot é o que vale.
7. **Contrato:** `MarketStatus` ganha o campo `origin`, um acréscimo que não quebra o contrato. É com ele que o motor ignora os próprios comandos ao reler o tópico. O checkpoint também ganha mensagens Protobuf próprias.

## Consequências

- **Memória:** o perfil `stream` do Compose deixa de existir, e os cerca de 2 GB reservados ao Flink ficam livres no orçamento do ADR 0001.
- **Regras de negócio no motor:** a lógica de ao vivo passa a fazer parte do processo crítico. Uma falha nela derruba a precificação. Por isso ela é pura, coberta por testes de propriedade e tem um teste de caos que derruba o motor no meio da partida.

## Resultados medidos (2026-12-11)

| Medida                                             | Valor                               | Comando                                   |
| -------------------------------------------------- | ----------------------------------- | ----------------------------------------- |
| Gol → SUSPENSO dentro do motor (span `suspend`)    | < 0,1 ms                            | trace no Tempo                            |
| Gol forçado → SUSPENSO, partida completa           | 1,41 ms (p99 de 5 gols: 2,17 ms)    | `make e2e`                                |
| Gol → SUSPENSO confirmado, 100 partidas a 10x, p99 | 5,42 ms (p50 1,53; p90 2,77; n=360) | `make bench-latency MATCHES=100 SPEED=10` |
| Mesma medida antes do checkpoint em rodízio        | 15,0 ms (p90 2,87; n=360)           | idem                                      |

O corpo da distribuição está bem abaixo da meta. A cauda vem dos saltos pelo broker na VM do Docker Desktop, com o Mac usando de 6 a 7 GB de swap: o maior atraso de trânsito chegou a 92 ms na mesma rodada. É o mesmo limite registrado no ADR 0009. **Proposta de desvio:** aceitar a Fase 5 com o p99 < 5 ms sob carga comprovado na VM Linux da Fase 12 (passo 12.5 do roteiro), junto com o p99 < 2 ms do motor.

**Decisão do usuário (2026-12-11):** desvio aceito. O p99 < 5 ms do gol à suspensão sob carga será comprovado na VM Linux da Fase 12 (passo 12.5), junto com o p99 < 2 ms do motor (ADR 0009). Não há mais otimização do motor para esta meta: ele responde por menos de 0,2 ms do caminho.
