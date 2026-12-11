# live-control

**O que é:** a máquina de estados dos mercados de uma partida (regras 5 e 6 do `HANDOFF.md`). É uma crate pura: recebe sinais (gol, pênalti marcado ou perdido, vermelho, VAR, fim de jogo, abandono, comandos manuais) e devolve as transições que o motor deve publicar e se ele deve repreçar.

**Por que existe:** a decisão de suspender precisa sair antes de qualquer cálculo e não pode depender de rede. Por isso roda dentro do motor, sem I/O, e é testada isoladamente (ADR 0010).

## Regras

- Estados: `Open`, `Suspended`, `Closed`, `Settled`, `Voided`. Transições permitidas: `allowed()`.
- Gol, pênalti, vermelho e início de VAR suspendem; a partida reabre só depois de repreçar (`after_reprice`) e se nenhuma trava estiver ativa.
- Travas: pênalti (até o gol ou a perda), VAR (até o fim da revisão) e trader (até um `ManualReopen`).
- Fim de jogo fecha (passando por `Open` se estava suspensa); abandono anula.
- `restore()` reconstrói o estado e as travas a partir de um checkpoint.

## Como testar

```bash
./scripts/cargo.sh test -p live-control   # unidade + proptest com 2.000 sequências aleatórias de sinais
```

## O que observar

O proptest confere que nenhuma sequência de sinais produz uma transição proibida, que as transições se encadeiam e que a partida nunca reabre com uma trava ativa. Casos que já falharam ficam em `proptest-regressions/` e rodam sempre.
