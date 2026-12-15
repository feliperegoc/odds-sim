# ADR 0004 – Modelo do gerador de partidas

- **Status:** aceito (Fase 2 aprovada em 2026-12-10)
- **Data:** 2026-12-10

## Contexto

A Fase 2 pede partidas simuladas minuto a minuto (gols por Poisson com taxas por time, cartões, pênaltis, escanteios, substituições e um evento de pressão que aumenta a taxa por alguns minutos), reprodutíveis por seed, e um teste estatístico: com 10.000 partidas, a média de gols por time precisa cair no IC de 99% da taxa configurada.

O conflito é este: se a pressão e os vermelhos alterarem a taxa, a média de gols deixa de ser a taxa configurada, e o teste do handoff falha por construção.

## Decisões

1. **Intensidade normalizada pela esperança exata.** Para cada time e cada minuto, a probabilidade de gol é `λ/90 × M_t / E[M_t]`, em que `M_t` é o multiplicador do estado atual (pressão, vermelhos próprios e do adversário). `E[M_t]` sai de forma fechada (os vermelhos seguem binomiais) e de uma programação dinâmica pequena (pressão), em `domain/intensity.py`. O efeito continua real em cada partida, e a média fica exatamente em `λ`. Pênaltis convertidos e gols anulados pelo VAR também entram na conta (a taxa "bruta" é dividida pela probabilidade de o gol sobreviver ao VAR).
2. **Um sorteio de Bernoulli por minuto** para cada processo, no lugar de Poisson por minuto. A esperança é idêntica, e assim nunca há dois gols de jogada do mesmo time no mesmo minuto.
3. **Determinismo entre versões do Python:** só `random.random()` é usado (a única função com reprodutibilidade garantida). Cada partida recebe a seed `"<seed>:<índice>"`, então o resultado não depende de quantas partidas rodam juntas nem da ordem do agendador. O `event_id` é um UUIDv5 de `(match_id, sequence)`.
4. **Simulador puro com ações ordenadas pelo relógio do jogo:** cobranças de pênalti (75 s depois) e revisões do VAR (até 110 s depois) podem passar para o minuto seguinte, mas nunca do fim do tempo de jogo. O cobrador é escolhido na hora da cobrança, para nunca ser um jogador fora de campo.
5. **Segundo amarelo:** o vermelho é um processo próprio. Quando ele cai num jogador já amarelado, sai um `YELLOW_CARD` seguido de `RED_CARD`. Os amarelos não geram vermelhos por conta própria, porque isso quebraria a forma fechada de `E[M_t]`.
6. **Acréscimos não-quebrantes ao `MatchEvent`:** `LINEUP_ANNOUNCED`, `PENALTY_MISSED`, `replaced_player_id`, `lineup_player_ids` e `var_overturned`. Sem eles, o motor não saberia que um pênalti perdido encerra a suspensão, e a liquidação não saberia quem entrou em campo (prop anulada se o jogador não jogou). O `buf breaking` passou contra a `main`.
7. **Os testes estatísticos ficam fora da suíte rápida** (`slow`): 9 configurações × 10.000 partidas levam cerca de 33 s. Eles rodam no `make test-all` e num passo próprio da CI.
8. **O gerador ainda não tem imagem Docker.** Por enquanto ele roda no host. A imagem multi-arquitetura vem na Fase 4, quando o caminho crítico precisar rodar inteiro dentro da rede do Compose (ADR 0001).

9. **Agendador único com simulação adiantada.** A primeira versão tinha uma corrotina por partida. No teste de 500 partidas a 50×, o atraso p99 em relação ao horário previsto ficou entre 54 e 72 ms. A causa estava nas rajadas sincronizadas: as 500 partidas começam juntas, então cerca de 1.500 eventos caem no instante 0 e cerca de 1.000 no intervalo.
   - **Hipótese inicial, errada em parte:** o custo de acordar uma corrotina por evento. Trocar tudo por um agendador único, com uma fila de prioridade por horário previsto, quase não mudou o p99 (de 36 para 35 ms, medido sem Kafka).
   - **Causa medida:** cerca de 5 µs por evento num laço contínuo, quase tudo simulando o próximo minuto. Dentro das rajadas o custo sobe para cerca de 33 µs por evento, porque o processo passa a maior parte do tempo dormindo e o Mac reduz o clock da CPU.
   - **Correção:** usar o tempo ocioso entre eventos para simular adiantado, até `lookahead_seconds` (padrão de 120 s de jogo) à frente da agenda. Na hora da rajada sobra só publicar. Um teste garante que os eventos publicados são idênticos aos da simulação direta.
   - **Resultado com Kafka, 500 partidas a 50×:** p99 de 15,9 ms e máximo de 19,7 ms (antes, entre 54 e 72 ms). Sem Kafka, o p99 cai de 35 para 6,4 ms.
   - **Ponto de atenção:** esse atraso é do gerador, em relação ao horário previsto de cada evento. A latência do caminho crítico não depende dele, porque é medida a partir do header `x-created-at-ns`, gravado na hora da publicação.

## Consequências

- A tabela esperado × simulado é gerada por `uv run odds-sim-calibrate` e não precisa de edição manual.
- A Fase 3 pode testar a recuperação das forças dos times com dados deste gerador, porque os parâmetros verdadeiros (ataque e defesa) são exatamente os do YAML.

## Atualização (2026-12-11, Fase 5)

O limite de atraso do gerador (p99 < 50 ms com 500 partidas a 50×) saiu do teste de integração `test_500_matches_at_50x_lose_no_messages`. Na CI, com o mesmo código, o p99 oscilou entre passar e chegar a 72,6 ms, porque o runner é compartilhado e o motor consome os mesmos eventos durante o teste. O teste continua exigindo o que o `HANDOFF.md` pede: nenhuma mensagem perdida, duplicada ou fora de ordem.

O atraso continua medido pelo `make bench-latency`, na seção `simulator.schedule_lag_ms` de `docs/benchmarks/*.json`. A meta de p99 < 50 ms com 500 partidas a 50× passa a ser comprovada na VM de benchmark (passo 12.5 do roteiro). Aprovado pelo usuário no checkpoint da Fase 5 (ocorrência 19 de `docs/ESTADO-ATUAL.md`).

## Atualização (2026-12-15, Fase 7)

O gerador ganhou uma janela antes do jogo (`--pre-match-s`, `SIM_PRE_MATCH_S`, padrão 0): as escalações saem no início da corrida e o resto da partida, a começar pelo `KICK_OFF`, sai `pre_match_s` segundos de relógio depois. Com velocidade 0 não há espera. Serve às apostas antes do jogo e ao CLV de fechamento (ADR 0012, ocorrência 36). Com o padrão 0, o calendário de publicação é o mesmo de antes.
