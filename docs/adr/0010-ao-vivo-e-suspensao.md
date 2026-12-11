# ADR 0010 – Ao vivo e suspensão: máquina de estados dentro do motor

- **Status:** proposto (aguardando aprovação da Fase 5)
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
4. **Ordem no caminho crítico:** o comando de suspensão é publicado **antes** do cálculo. Com isso, o tempo até suspender não inclui o cálculo. O motor mede o tempo do gol até a suspensão confirmada pelo broker num histograma próprio. Todo evento de perigo gera um trace, sem amostragem, com os spans suspender, recalcular e reabrir.
5. **Fim e abandono:**
   - **`FULL_TIME`:** fecha os mercados. Se a partida estiver suspensa, primeiro reabre só o estado, sem publicar odds, e depois fecha. Assim a regra de transição é respeitada.
   - **`ABANDONED`:** anula.
6. **Recuperação:**
   - **Checkpoint:** a cada `checkpoint_interval_ms` (padrão 1 s), o motor grava um checkpoint por partição de eventos no tópico compactado `engine.checkpoints`, com o estado de cada partida e o próximo offset.
   - **Ao reiniciar:** restaura as partidas e reprocessa `match.events` a partir dos offsets salvos.
   - **Primeira publicação depois de restaurar:** é sempre um snapshot. A entrega é pelo menos uma vez: um evento entre o último checkpoint e a queda pode gerar uma atualização com número já visto, e o snapshot é o que vale.
7. **Contrato:** `MarketStatus` ganha o campo `origin`, um acréscimo que não quebra o contrato. É com ele que o motor ignora os próprios comandos ao reler o tópico. O checkpoint também ganha mensagens Protobuf próprias.

## Consequências

- **Memória:** o perfil `stream` do Compose deixa de existir, e os cerca de 2 GB reservados ao Flink ficam livres no orçamento do ADR 0001.
- **Regras de negócio no motor:** a lógica de ao vivo passa a fazer parte do processo crítico. Uma falha nela derruba a precificação. Por isso ela é pura, coberta por testes de propriedade e tem um teste de caos que derruba o motor no meio da partida.
