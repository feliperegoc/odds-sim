# odds-sim

Simulador de uma plataforma B2B de odds esportivas, **com dados falsos**. Serve para estudar como as peças de uma plataforma dessas conversam entre si, medir desempenho de verdade (latência p50/p99, throughput, CPU, memória) e funcionar como portfólio e laboratório.

O plano completo, com fases, arquitetura e regras de negócio, está em [`HANDOFF.md`](HANDOFF.md). O andamento fica em [`docs/PROGRESSO.md`](docs/PROGRESSO.md) e as decisões em [`docs/adr/`](docs/adr/).

## Primeiros passos

```bash
make doctor   # confere ferramentas, versões e a máquina
make setup    # instala dependências (uv, pnpm, cargo) e os hooks do pre-commit
make test     # testes rápidos das três linguagens
make help     # lista todos os comandos
```

## Estrutura

| Pasta       | O que tem                                                       |
| ----------- | --------------------------------------------------------------- |
| `proto/`    | contratos Protobuf (Fase 1)                                     |
| `services/` | serviços: gerador (Python), motor, API, BetBuilder (Rust), etc. |
| `quant/`    | modelos quantitativos e pipelines (Fase 3)                      |
| `web/`      | console de trading (React) e widget (Lit)                       |
| `infra/`    | Terraform, k3s e observabilidade                                |
| `tests/`    | ponta a ponta e carga (k6)                                      |
| `docs/`     | ADRs, progresso e regras de negócio                             |

## Fora do escopo

Dinheiro real, dados esportivos licenciados e dados pessoais de apostadores reais.
