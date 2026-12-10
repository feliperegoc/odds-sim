# Regras de negócio

Cada regra da seção 4 do `HANDOFF.md`, com os testes que a cobrem. A coluna "Testes" é preenchida à medida que as fases entregam o código.

| #   | Regra                                                                                                               | Fase | Testes   |
| --- | ------------------------------------------------------------------------------------------------------------------- | ---- | -------- |
| 1   | Mercados: 1X2, Mais/Menos 0,5–4,5, handicap asiático −1,5 a +1,5, ambas marcam, prop "jogador X marca"              | 3, 4 | pendente |
| 2   | Probabilidade: Poisson bivariado / Dixon-Coles; ao vivo com taxas restantes ajustadas por placar e cartões          | 3, 4 | pendente |
| 3   | Margem de 6% pelo método proporcional (power e Shin opcionais); soma = 1 + margem ± 1e-6                            | 3, 4 | pendente |
| 4   | Odd mínima 1,01; não publicar seleções com probabilidade < 0,4%                                                     | 4    | pendente |
| 5   | Estados: ABERTO ⇄ SUSPENSO, ABERTO → FECHADO → LIQUIDADO, ANULADO de qualquer estado; nada publicado em SUSPENSO    | 5    | pendente |
| 6   | Gol, pênalti, vermelho e VAR suspendem todos os mercados; reabre só após reprecificação                             | 5    | pendente |
| 7   | Distribuição por cliente: margem, limites, catálogo; snapshot + deltas com sequência; buraco → novo snapshot        | 6    | pendente |
| 8   | Apostas só em mercado aberto, com a odd atual (ou dentro da tolerância); atraso ao vivo de 3 s; recusa se suspender | 7    | pendente |
| 9   | Exposição por seleção e cliente; teto reduz o limite de stake; fator de stake por CLV                               | 7    | pendente |
| 10  | Liquidação: ganha, perde, push, anulada; abandono e prop sem jogador anulam; ledger imutável soma zero              | 7    | pendente |
| 11  | BetBuilder: Monte Carlo com correlação; recusa contraditórias; pre-canned em cache                                  | 8    | pendente |
| 12  | CoPilot: texto → combinação válida via API do BetBuilder; odd sempre da API                                         | 10   | pendente |
