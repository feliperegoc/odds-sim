# ADR 0003 – Infraestrutura local e contratos (Fase 1)

- **Status:** proposto (aguardando aprovação da Fase 1)
- **Data:** 2026-12-10

## Contexto

A Fase 1 pede Redpanda (+ Console), PostgreSQL, Redis, ClickHouse, MinIO e grafana/otel-lgtm com healthcheck e limite de memória; contratos Protobuf; tópicos particionados por `match_id`; migrações do Postgres; e tabelas do ClickHouse. Ao montar a stack, surgiram decisões e um desvio forçado do plano.

## Decisões

### 1. RustFS no lugar do MinIO (desvio do plano)

O MinIO deixou de publicar imagens da edição comunitária: `hub.docker.com/v2/repositories/minio/minio` responde 404 e o quay.io não tem tags ativas. Usar uma imagem antiga e sem atualizações seria um risco de segurança, mesmo num laboratório.

| Opção            | Licença    | Imagem amd64 + arm64 | Compatível com S3 | Esforço                                                         |
| ---------------- | ---------- | -------------------- | ----------------- | --------------------------------------------------------------- |
| **RustFS 1.0.7** | Apache 2.0 | sim                  | sim               | binário único, mesmas portas e o mesmo modelo de chave do MinIO |
| SeaweedFS        | Apache 2.0 | sim                  | sim (gateway)     | master + volume + filer, mais peças                             |
| Garage           | AGPL       | sim                  | sim               | exige configurar o layout do cluster                            |

**Escolha: RustFS.** O código só fala com a API S3 (via `boto3`), então trocar de novo é só mudar a imagem. O serviço se chama `object-storage` no Compose, e não pelo nome do produto.

### 2. Valkey como "Redis"

Usamos `valkey/valkey:9.2` (licença BSD, mantido pela Linux Foundation), compatível com o protocolo do Redis. O handoff já admite essa opção. Os clientes `redis` funcionam sem mudança.

### 3. Migrações com golang-migrate em contêiner

- Os arquivos ficam em `migrations/postgres/NNNNNN_nome.{up,down}.sql`, formato aceito tanto pelo golang-migrate quanto pelo `sqlx`.
- A ferramenta roda pela imagem `migrate/migrate` (perfil `tools`), então não há nada para instalar na máquina nem na CI.
- Cada migração roda dentro de uma transação (`BEGIN`/`COMMIT`).
- **Invariantes no próprio banco, como segunda linha de defesa:**
  - ledger só aceita inserção (gatilhos bloqueiam `UPDATE`, `DELETE` e `TRUNCATE`);
  - toda transação do ledger soma zero por moeda (gatilho de constraint adiado para o commit);
  - transições de estado do mercado validadas (seção 4, item 5);
  - dinheiro sempre em unidades menores (`bigint`).
- As faixas de linha (0,5 a 4,5 nos totais; −1,5 a +1,5 no handicap) **não** estão no esquema. Elas são configuração (ADR 0002). O banco só garante passos de meio gol.

### 4. Contratos Protobuf

- **Pacote `oddsim.v1`** em `proto/oddsim/v1/`. Lint com as regras `STANDARD` + `COMMENTS` (todo enum e toda mensagem documentados). Verificação de quebra com `WIRE_JSON`.
- **Nomes:** a mensagem pedida `MarketStatus` é o comando ou notificação, e o enum de estados se chama `MarketState`, para evitar conflito de nomes.
- **Dinheiro:** `int64 *_minor` (unidades menores). Odds e probabilidades em `double`.
- **Latência:** o produtor grava o header Kafka `x-created-at-ns`. O `PriceUpdate` copia esse instante em `source_event_created_at`, para medir a latência de ponta a ponta.
- **Código gerado:** fica fora do repositório. `make proto` (`buf generate` com o `protoc` local) gera o pacote `odds-proto` para Python, e a CI gera de novo em cada job. O Rust (Fase 4) vai usar o `prost` com os mesmos arquivos.

### 5. Tópicos

São cinco tópicos, com `TOPIC_PARTITIONS` (padrão 6) e retenção de 7 dias, todos parâmetros do `.env`. A chave de toda mensagem é o `match_id`, o que garante a ordem dentro de cada partida. O script `scripts/create-topics.sh` é idempotente.

### 6. ClickHouse

- `odds.odds_history` (MergeTree, partição mensal, TTL de 180 dias): uma linha por preço publicado.
- `odds.closing_odds` (ReplacingMergeTree por `sequence`): alimentada por uma view materializada. Guarda a última odd de cada seleção, que é a base do CLV (seção 4, item 9).
- O banco se chama fixo `odds`, porque os scripts de inicialização SQL não leem variáveis de ambiente.
- A memória do servidor tem teto de 1,2 GB (`infra/clickhouse/config.d/memory.xml`).

## Consequências

- **Plataformas das imagens:** `make check-images` confere, em toda CI, que cada imagem do Compose tem versão `linux/amd64` e `linux/arm64`.
- **CI:** um job sobe a stack num runner e roda `make test-infra`, o que pega regressões de infraestrutura em todo PR.
- **Fase 3:** os buckets `datalake` e `mlflow-artifacts` já existem para o data lake e para os artefatos do MLflow.
