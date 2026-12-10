# infra

**O que é:** a infraestrutura local (Docker Compose), as configurações dos bancos e, nas próximas fases, o Terraform, o k3s e os dashboards do Grafana.

**Por que existe:** para subir com um comando tudo de que os serviços precisam, com os mesmos limites de memória do orçamento do ADR 0001.

| Serviço                       | Porta local                            | Para quê                            |
| ----------------------------- | -------------------------------------- | ----------------------------------- |
| Redpanda (API Kafka)          | 19092                                  | barramento de eventos               |
| Redpanda Console              | http://localhost:8080                  | ver tópicos e mensagens             |
| PostgreSQL 16                 | 5432                                   | clientes, mercados, apostas, ledger |
| Valkey (protocolo Redis)      | 6379                                   | preço atual                         |
| ClickHouse                    | http://localhost:8123                  | histórico de odds                   |
| RustFS (S3)                   | 9000, console em http://localhost:9001 | data lake                           |
| Grafana + OTLP (perfil `obs`) | http://localhost:3000, OTLP 4317/4318  | métricas, logs e traces             |

Todas as portas e senhas (só de desenvolvimento) vêm do `.env`. O `make up` cria esse arquivo a partir do `.env.example` se ele não existir.

**Como rodar:**

```bash
make up          # sobe tudo, cria tópicos e buckets e aplica as migrações
make ps          # estado dos serviços
make test-infra  # testes de integração
make down        # derruba tudo e apaga os volumes
```

`make up PROFILES=` sobe só o núcleo, sem o Grafana.

**O que observar:**

- O `make up` só termina quando todos os serviços estão healthy (`--wait`, limite em `UP_TIMEOUT`, padrão de 120 s).
- Para ver o uso real de memória: `docker stats --no-stream`.
- As migrações ficam em `migrations/postgres` e o esquema do ClickHouse em `infra/clickhouse/init`.
