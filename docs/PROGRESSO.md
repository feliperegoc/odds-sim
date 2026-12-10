# Progresso

| Data       | Fase                           | Situação                   | Testes                                                                                                                                 |
| ---------- | ------------------------------ | -------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| 2026-12-09 | 0 – Ambiente e esqueleto       | ✅ aprovada (PR #1, merge) | `make test`: Python 4 passed, Rust 3 passed, TypeScript 2 passed; `make lint` ok; CI verde nos 3 jobs                                  |
| 2026-12-10 | 1 – Contratos e infra local    | ✅ aprovada (PR #2, merge) | `make test-infra`: 28 passed; `make up` 14 s local / 101 s CI; `make test`: Python 6, Rust 3, TypeScript 2 passed; CI verde nos 5 jobs |
| 2026-12-10 | 2 – Gerador de partidas falsas | ✅ aprovada (PR #3, merge) | `make test`: Python 42, Rust 3, TypeScript 2; `make test-slow`: 13; `make test-infra`: 29 passed; CI verde nos 5 jobs                  |
| 2026-12-10 | 3 – Modelos quantitativos      | ✅ aprovada (PR #4, merge) | `make test`: Python 94, Rust 3, TypeScript 2; `make test-slow`: 14; `make test-infra`: 34 passed; CI verde nos 6 jobs                  |
| 2026-12-10 | 4 – Motor de preço em Rust     | em andamento               | –                                                                                                                                      |
