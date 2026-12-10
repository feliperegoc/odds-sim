# feed-simulator

**O que é:** o gerador de partidas falsas. Ele faz o papel do feed oficial de dados esportivos.

**Por que existe:** o motor de preço precisa de eventos (gols, cartões, pênaltis) chegando em tempo real. Como não usamos feeds licenciados, simulamos os eventos.

**Situação:** só o esqueleto e um teste trivial (Fase 0). A simulação de verdade chega na Fase 2.

**Como testar:** `make test-py`.
