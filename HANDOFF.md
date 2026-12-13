# Handoff: simulador de plataforma de odds B2B

> Documento para o Claude Code. Leia inteiro antes de começar. O trabalho é dividido em fases, e **cada fase termina num checkpoint de aprovação**: pare, mostre os testes rodando e espere a resposta do usuário antes de seguir.

---

## 0. Como trabalhar neste projeto

1. **Uma fase por vez.** Não comece a fase seguinte sem a mensagem "aprovado" do usuário.
2. **Nada está pronto sem teste.** Todo código novo vem com testes, e a fase só termina com todos passando. Mostre a saída real dos comandos, sem resumir nem inventar números.
3. **Teste antes de afirmar.** Se você diz que algo funciona, foi porque rodou e viu funcionar. Se não conseguiu testar, diga isso.
4. **Explique o que fez.** Cada componente tem um `README.md` curto, em português, respondendo: o que é, por que existe, como rodar, como testar e o que observar.
5. **Registre decisões.** Toda escolha relevante (tecnologia, trade-off, desvio deste plano) vira um ADR curto em `docs/adr/NNNN-titulo.md`.
6. **Commits pequenos.** Cada fase fica numa branch `fase-NN-nome`, com commits pequenos e mensagens claras. Ao fim, abra um PR (ou peça para o usuário fazer o merge).
7. **Nunca commite segredos.** Use `.env` (no `.gitignore`) e um `.env.example` sem valores reais.
8. **Mantenha o roteiro em vigor.** `docs/ESTADO-ATUAL.md` tem os passos de todas as fases com as mudanças já ocorridas, o passo atual e o próximo. Atualize a cada passo concluído, a cada ocorrência que mude o plano e antes de encerrar a sessão (regras no próprio arquivo).
9. **Na dúvida, pergunte.** Se algo neste documento estiver ambíguo ou parecer errado, pergunte antes de decidir sozinho algo difícil de desfazer.

### Mensagem padrão de checkpoint

Ao terminar cada fase, envie exatamente neste formato:

```
## Checkpoint – Fase N: <nome>
**O que foi feito:** <3 a 6 bullets>
**Como testei:** <comandos rodados>
**Resultado dos testes:** <saída real resumida: X passed, Y failed, cobertura, latências>
**Critérios de aceite:** <cada critério com ✅ ou ❌>
**Decisões e desvios:** <links para ADRs, ou "nenhum">
**Riscos ou pendências:** <lista, ou "nenhum">
**Como você pode conferir:** <1 a 3 comandos que o usuário roda para ver funcionando>

Posso seguir para a Fase N+1 (<nome>)?
```

### Se a fase for aprovada
1. Faça o merge da branch (ou confirme que o usuário fez).
2. Atualize `docs/PROGRESSO.md` com a data, a fase e o resultado dos testes.
3. Crie a branch da fase seguinte e comece.

### Se a fase for reprovada ou vier com ajustes
1. Liste os ajustes pedidos como itens.
2. Corrija, **rode todos os testes de novo** (não só os novos) e mande um novo checkpoint.
3. Se o ajuste muda a arquitetura, registre num ADR.

---

## 1. Contexto e objetivo

A Sporting Risk (sportingrisk.com) é uma empresa B2B que calcula odds e fornece tecnologia de trading para casas de apostas: odds de resultado, handicap, totais e props, trading automatizado, BetBuilder pré-jogo e ao vivo, gestão de risco, widgets e console de trading. Ela anuncia latência abaixo de 2 ms e integração por REST e WebSocket.

**Objetivo:** construir um **sistema simulado, com dados falsos**, que use as mesmas tecnologias que uma plataforma dessas usaria, para:
- entender como cada peça funciona e conversa com as outras;
- medir desempenho de verdade (latência p50/p99, throughput, uso de CPU e memória);
- servir de portfólio e de laboratório.

**Fora do escopo:** dinheiro real, dados esportivos licenciados, dados pessoais de apostadores reais, qualquer operação comercial de apostas.

---

## 2. Arquitetura

```
                 [Data lake: MinIO/S3 + Parquet] ──treino──> [Modelos: Python + MLflow + Dagster]
                          ^                                              │ parâmetros
                          │ histórico                                    v
[Gerador de partidas] ──> [Redpanda (Kafka API)] ──eventos──> [Motor de preço (Rust)] ──deltas──> [API REST + WebSocket] ──> [Clientes k6]
                          │                                    ^       │                          ^      │ apostas
                          v                                    │       ├──> [Redis: preço atual]   │      v
                    [Flink: ao vivo e suspensão] ──suspender───┘       └──> [ClickHouse: histórico] │  [Risco + Liquidação: Postgres]
                                                                                                    │
                                                  [BetBuilder: Monte Carlo em Rust] ──combinadas────┘
Transversal: OpenTelemetry → Grafana (métricas, logs, traces) · Console de trading (React) · CoPilot de IA (API do Claude)
```

O caminho crítico de latência (meta < 2 ms dentro do sistema) é: **gerador → Redpanda → motor → API**. Esses componentes rodam sempre na mesma máquina ou rede durante os benchmarks.

### Componentes e tecnologias

| Componente | Tecnologia | Por quê |
|---|---|---|
| Gerador de partidas falsas | Python 3.12 | Faz o papel do feed oficial. Simula lances com Poisson e publica eventos. |
| Barramento de eventos | Redpanda (API Kafka) | Compatível com Kafka, um binário só, sem JVM, consome menos memória. |
| Contratos de mensagens | Protobuf + Buf | Esquema tipado, versionado e verificado contra quebras. |
| Modelos quantitativos | Python (NumPy, SciPy, Polars), MLflow, Dagster | Treino offline. Só os parâmetros vão para o motor. |
| Motor de preço | Rust (tokio, rdkafka, prost) | Caminho crítico, sem garbage collector, latência previsível. |
| Ao vivo e suspensão | Apache Flink (PyFlink ou Java) | Processamento de stream com estado. Alternativa leve: Kafka Streams (ver ADR na Fase 5). |
| Preço atual | Redis (ou Valkey) | Leitura rápida em memória para a API e o console. |
| Histórico de odds | ClickHouse | Banco colunar para relatórios. |
| Cadastro, apostas e liquidação | PostgreSQL 16 | Transacional, ledger imutável. |
| API de distribuição | Rust (axum) + Envoy | REST para cadastro e configuração. WebSocket com snapshot e deltas numerados. |
| BetBuilder | Rust (rayon) + cache Redis | Monte Carlo paralelo para combinadas do mesmo jogo. |
| Console de trading | React + TypeScript + Vite, AG Grid, ECharts | Grade em tempo real e ações manuais. |
| Widget embutível | Web Component (Lit) | Os sportsbooks incorporam com uma tag. |
| CoPilot de IA | API do Claude com tool calling | Monta apostas a partir de texto e chama a API de preço. Nunca calcula a odd. |
| Observabilidade | OpenTelemetry, Prometheus, Grafana (local: imagem grafana/otel-lgtm; nuvem: Grafana Cloud Free) | Traces de ponta a ponta e latência por etapa. |
| Testes de carga | k6 | Milhares de conexões WebSocket e apostas simuladas. |
| Orquestração | Docker Compose (local) e k3s (nuvem) | Leve, cabe numa VM pequena. |
| Infraestrutura como código | Terraform | Sobe e derruba VMs de benchmark por hora. |
| CI | GitHub Actions | Roda lint, testes e contratos em todo PR. |

**Todas as imagens precisam funcionar em `linux/amd64` e `linux/arm64`**, porque a VM gratuita da Oracle é ARM.

---

## 3. Estrutura do repositório

```
odds-sim/
├── CLAUDE.md                 # regras permanentes (ver arquivo separado)
├── HANDOFF.md                # este documento
├── Makefile                  # comandos únicos: make up, make test, make bench, make load
├── docker-compose.yml
├── .env.example
├── proto/                    # contratos Protobuf + buf.yaml
├── services/
│   ├── feed-simulator/       # Python
│   ├── pricing-engine/       # Rust
│   ├── live-control/         # Flink
│   ├── distribution-api/     # Rust (axum)
│   ├── betbuilder/           # Rust
│   ├── risk-settlement/      # Rust ou Python (decidir em ADR)
│   └── copilot/              # Python ou TypeScript
├── quant/                    # modelos, notebooks, pipelines Dagster
├── web/
│   ├── trading-console/      # React
│   └── widget/               # Lit
├── infra/
│   ├── terraform/
│   ├── k3s/
│   └── otel/                 # coletor e dashboards do Grafana
├── tests/
│   ├── e2e/
│   └── load/                 # scripts k6
└── docs/
    ├── adr/
    ├── PROGRESSO.md
    └── regras-de-negocio.md
```

---

## 4. Regras de negócio que o sistema precisa implementar

Documente cada uma em `docs/regras-de-negocio.md` e ligue cada regra aos testes que a cobrem.

1. **Mercados:** 1X2 (casa, empate, fora), Mais/Menos de 0,5 a 4,5 gols, handicap asiático (-1,5 a +1,5), ambas marcam e uma prop de jogador ("jogador X marca").
2. **Probabilidade:** placar modelado com Poisson bivariado/Dixon-Coles. Ao vivo, usa as taxas restantes proporcionais ao tempo que falta, ajustadas por placar e cartões.
3. **Margem:** margem padrão de 6% aplicada pelo método proporcional. Os métodos power e Shin são opcionais, por cliente. A soma das probabilidades implícitas de um mercado deve ser igual a 1 + margem (tolerância de 1e-6).
4. **Limites de odd:** mínima de 1,01. Não publicar seleções com probabilidade abaixo de 0,4%.
5. **Estados do mercado:** `ABERTO → SUSPENSO → ABERTO`, `ABERTO → FECHADO → LIQUIDADO`, e `ANULADO` a partir de qualquer estado. Nenhuma odd é publicada enquanto o mercado está suspenso.
6. **Suspensão:** gol, pênalti marcado, cartão vermelho e revisão do VAR suspendem todos os mercados da partida. A reabertura só acontece depois da nova precificação.
7. **Distribuição:** cada cliente (sportsbook) tem margem, limites e catálogo próprios. O WebSocket manda um snapshot e depois deltas com número de sequência crescente. O cliente que detecta um buraco na sequência pede um novo snapshot.
8. **Apostas:** aceitas só em mercado aberto e com a odd atual (ou dentro da tolerância configurada). Ao vivo, há um atraso de aceitação configurável (padrão de 3 s). Se o mercado for suspenso nesse intervalo, a aposta é recusada.
9. **Risco:** exposição em tempo real por seleção e por cliente. Quando a exposição passa do teto, o limite de stake daquela seleção cai. Cada apostador tem um fator de stake, calculado pelo CLV (odd apostada comparada com a odd de fechamento).
10. **Liquidação:** ao fim do jogo, cada aposta vira ganha, perdida, devolvida (push) ou anulada. Partida abandonada anula as apostas de mercados não decididos. Prop de jogador que não entrou em campo é anulada. O ledger é imutável e a soma dos lançamentos fecha em zero.
11. **BetBuilder:** combina seleções do mesmo jogo levando em conta a correlação, via Monte Carlo. Seleções contraditórias (ex.: "casa vence" + "fora vence") são recusadas. Combinações prontas (pre-canned) são calculadas antes e ficam em cache.
12. **CoPilot:** transforma texto em uma combinação válida e chama a API do BetBuilder. Toda odd que ele mostra vem da API, nunca do modelo de linguagem.

---

## 5. Política de testes (vale para todas as fases)

| Tipo | Ferramenta | Quando |
|---|---|---|
| Unitário | `pytest`, `cargo test`, `vitest` | Toda função com regra de negócio |
| Baseado em propriedades | `hypothesis` (Python), `proptest` (Rust) | Cálculo de probabilidade, margem e liquidação |
| Paridade | pytest comparando Rust com a implementação de referência em Python | Motor e BetBuilder |
| Integração | `testcontainers` (Redpanda, Postgres, Redis, ClickHouse) | Todo serviço que fala com outro |
| Contrato | `buf lint`, `buf breaking`, validação OpenAPI | Toda mudança em `proto/` ou na API |
| Ponta a ponta | `make e2e` (Compose + script que simula um jogo e confere o resultado) | Ao fim de toda fase a partir da 4 |
| Benchmark | `criterion` (Rust), `pytest-benchmark` | Motor, API e BetBuilder |
| Carga | `k6` com thresholds | Fases 6, 7, 8 e 11 |
| Interface | Playwright | Console e widget |
| Estatístico | Testes com 10.000 simulações e intervalo de confiança | Gerador e modelos |

**Regras:**
- Cobertura mínima de 80% nas bibliotecas de regra de negócio (preço, margem, risco, liquidação).
- Os testes estatísticos usam uma seed fixa, para serem reproduzíveis.
- `make test` roda tudo o que é rápido. `make test-all` inclui integração, ponta a ponta e benchmarks.
- A CI no GitHub Actions roda lint, os testes unitários, os de contrato e os de integração em todo PR.
- Um bug encontrado vira primeiro um teste que falha, e só depois é corrigido.

---

## 6. Fases

Cada fase lista: objetivo, passos, testes de validação, critérios de aceite e checkpoint.

### Fase 0: Ambiente e esqueleto
**Objetivo:** repositório pronto, ferramentas verificadas, CI rodando.
**Passos:**
1. Verificar e informar as versões de Docker, Docker Compose, Rust (stable), Python 3.12+, uv, Node 20+, pnpm, k6, buf e Terraform. Instalar o que faltar, ou pedir ao usuário se precisar de permissão.
2. Informar CPU, RAM e arquitetura da máquina (para dimensionar a stack).
3. Criar a estrutura de pastas da seção 3, o `Makefile`, `.gitignore`, `.env.example`, `CLAUDE.md`, `docs/PROGRESSO.md` e `docs/adr/0001-stack.md`.
4. Configurar pre-commit (ruff, black, clippy, rustfmt, prettier).
5. Criar o workflow do GitHub Actions com um job de lint e um teste de exemplo.
6. Criar `make doctor`, que verifica todas as ferramentas e mostra as versões.

**Testes:** `make doctor` e `make test` (com um teste trivial por linguagem) passam localmente e na CI.
**Aceite:** CI verde. ADR 0001 confirma a stack ou registra os ajustes necessários para a máquina do usuário.
**Checkpoint:** mostre a saída do `make doctor`, as especificações da máquina e a proposta de limites de memória por serviço.

### Fase 1: Contratos e infraestrutura local
**Objetivo:** subir toda a infraestrutura com um comando e definir os contratos de mensagens.
**Passos:**
1. `docker-compose.yml` com Redpanda (+ Console), PostgreSQL, Redis, ClickHouse, MinIO e grafana/otel-lgtm, todos com healthcheck e limites de memória.
2. Em `proto/`: `MatchEvent`, `PriceUpdate` (com `sequence`), `MarketStatus`, `Bet`, `BetDecision`, `Settlement`.
3. Script que cria os tópicos (`match.events`, `prices.updates`, `markets.control`, `bets.placed`, `bets.decisions`), particionados por `match_id`.
4. Migrações do Postgres (sqlx ou Alembic) para clientes, mercados, apostas e ledger.
5. Tabelas do ClickHouse para o histórico de odds.

**Testes:** `make up` deixa todos os serviços healthy em menos de 2 min. Um teste de integração produz e consome uma mensagem Protobuf em cada tópico. `buf lint` passa. As migrações sobem e descem sem erro.
**Aceite:** `make up && make test-infra` verde, e `make down` limpa tudo.
**Checkpoint:** mostre `docker compose ps` com tudo healthy, o uso de memória (`docker stats --no-stream`) e a saída dos testes.

### Fase 2: Gerador de partidas falsas
**Objetivo:** produzir partidas realistas em tempo real ou acelerado.
**Passos:**
1. Simulação minuto a minuto: gols (Poisson com taxas por time), cartões, pênaltis, escanteios, substituições e um evento de "pressão" que aumenta a taxa por alguns minutos.
2. CLI com opções: número de partidas simultâneas, velocidade (1× a 100×), seed e duração.
3. Publicação no Redpanda com o horário de criação no header (necessário para medir latência).
4. Times e jogadores falsos com força configurável (arquivo YAML).

**Testes:** com 10.000 partidas, a média de gols por time fica dentro do intervalo de confiança de 99% da taxa configurada. A mesma seed gera a mesma partida. Um teste de integração confere 500 partidas a 50× sem perder mensagens.
**Aceite:** `make sim MATCHES=100 SPEED=10` roda e o Redpanda Console mostra os eventos.
**Checkpoint:** mostre a tabela de médias esperadas e obtidas e o throughput (eventos/s).

### Fase 3: Modelos quantitativos
**Objetivo:** estimar a força dos times e gerar os parâmetros para o motor.
**Passos:**
1. Implementar Dixon-Coles em Python (referência legível, com docstrings explicando a matemática).
2. Implementar o cálculo de referência de todos os mercados da seção 4 em Python (`quant/reference_pricing.py`). Ele é a fonte da verdade para os testes de paridade.
3. Pipeline no Dagster: lê o histórico do data lake (Parquet no MinIO), treina, registra no MLflow e publica os parâmetros (JSON versionado) num tópico e no Redis.
4. README explicando Poisson, Dixon-Coles e a margem com um exemplo numérico.

**Testes:** com dados sintéticos de parâmetros conhecidos, o modelo recupera as forças com erro abaixo de 5%. Propriedades testadas com hypothesis: probabilidades entre 0 e 1, somas iguais a 1, e a margem aplicada bate com a margem configurada. O MLflow registra a execução.
**Aceite:** `make train` gera uma versão nova no MLflow e publica os parâmetros.
**Checkpoint:** mostre as forças reais versus as estimadas e um print (ou a saída) do MLflow.

### Fase 4: Motor de preço em Rust
**Objetivo:** recalcular as odds a cada evento, dentro da meta de latência.
**Passos:**
1. Consumir `match.events` e os parâmetros. Manter o estado de cada partida em memória.
2. Calcular todos os mercados, aplicar a margem e publicar deltas em `prices.updates` (só o que mudou), com `sequence` por partida.
3. Escrever o preço atual no Redis e mandar o histórico ao ClickHouse em lote, de forma assíncrona e fora do caminho crítico.
4. Instrumentar com OpenTelemetry: um span por etapa e um histograma de latência do evento à publicação.
5. Respeitar o estado de suspensão vindo de `markets.control`.

**Testes:** unitários e proptest das fórmulas. **Paridade:** para 10.000 estados aleatórios, a odd do Rust é igual à da referência em Python (tolerância de 1e-6). O criterion mede o cálculo isolado (meta < 200 µs por partida). Um teste de integração faz uma partida passar pelo Redpanda e confere as odds publicadas. Outro teste garante que nada é publicado enquanto o mercado está suspenso.
**Aceite:** p99 do evento à publicação < 2 ms com 100 partidas simultâneas na máquina local, medido pelo OpenTelemetry e mostrado no Grafana.
**Checkpoint:** mostre o relatório do criterion, o p50/p99 do Grafana e a saída do teste de paridade.

### Fase 5: Ao vivo e suspensão
**Objetivo:** suspender os mercados na hora em eventos de perigo e reabrir depois da reprecificação.
**Passos:**
1. Abrir um ADR comparando Flink com Kafka Streams (ou processamento dentro do próprio motor) em memória, latência e complexidade. Implementar a opção escolhida.
2. Implementar a máquina de estados da seção 4, itens 5 e 6.
3. Publicar os comandos em `markets.control`.

**Testes:** gol → `SUSPENSO` em menos de 5 ms (p99). Nenhuma odd é publicada entre a suspensão e a reabertura. Transições inválidas são rejeitadas (teste de propriedade sobre sequências aleatórias de eventos). Um teste de caos derruba o processador e confere que o estado se recupera do Redpanda.
**Aceite:** `make e2e` com um gol forçado mostra no Grafana a sequência suspensão → reprecificação → reabertura.
**Checkpoint:** mostre a linha do tempo de um gol (trace do OpenTelemetry) e o ADR.

### Fase 6: API de distribuição
**Objetivo:** entregar odds aos clientes por REST e WebSocket.
**Passos:**
1. API em axum: REST (`/fixtures`, `/markets`, `/clients/{id}/config`), com especificação OpenAPI gerada.
2. WebSocket: autenticação, snapshot inicial, deltas numerados, pedido de novo snapshot ao detectar buraco, heartbeat.
3. Autenticação por OAuth2 client credentials (JWT assinado localmente). A margem e os limites de cada cliente são aplicados na saída.
4. Envoy na frente, com rate limit por cliente.

**Testes:** contrato OpenAPI validado. Um teste de reconexão derruba o socket no meio e confere que o cliente se recupera sem perder deltas. Um teste confere que dois clientes com margens diferentes recebem odds diferentes e corretas. k6 com 1.000 conexões WebSocket simultâneas: zero erros, e o p99 do evento até o cliente local fica abaixo de 10 ms.
**Aceite:** `make load SCENARIO=ws-1000` passa nos thresholds.
**Checkpoint:** mostre o resumo do k6 e o dashboard.

### Fase 7: Apostas, risco e liquidação
**Objetivo:** aceitar apostas, controlar a exposição e liquidar.
**Passos:**
1. Endpoint de aposta com as regras da seção 4, itens 8 e 9 (validação de odd, atraso ao vivo, recusa se suspenso).
2. Exposição em tempo real, limites dinâmicos e fator de stake por CLV.
3. Ledger no Postgres, com lançamentos imutáveis.
4. Liquidação ao fim do jogo, com as regras de anulação do item 10.

**Testes:** uma tabela de cenários de liquidação (ganha, perde, push no handicap, anulação por abandono, prop de jogador que não entrou) com o resultado esperado de cada um. Propriedade: o ledger sempre fecha em zero. Aposta durante a suspensão é sempre recusada. k6 com 500 apostas/s sem erros.
**Aceite:** um jogo simulado completo termina com todas as apostas liquidadas e os relatórios conferem com o ledger.
**Checkpoint:** mostre o relatório de liquidação de um jogo e a saída dos testes.

### Fase 8: BetBuilder
**Objetivo:** precificar combinadas do mesmo jogo levando em conta a correlação.
**Passos:**
1. Monte Carlo em Rust (rayon), simulando o resto da partida a partir do estado atual.
2. Validação de combinações (recusar as contraditórias).
3. Cache no Redis pelo hash da combinação e do estado da partida. Pre-canned calculadas antes.
4. Endpoint na API.

**Testes:** convergência: para combinações com solução analítica, o erro fica abaixo de 1% com N simulações (registre o N escolhido). Paridade com uma versão em Python. Um teste confere que a combinada "casa vence + mais de 2,5" tem probabilidade diferente do produto simples. Cache hit acima de 90% no cenário de carga.
**Aceite:** p99 < 20 ms sem cache e < 2 ms com cache, sob carga do k6.
**Checkpoint:** mostre o gráfico (ou tabela) de convergência e as latências.

### Fase 9: Console de trading e widget
**Objetivo:** dar aos traders uma tela em tempo real e aos sportsbooks um widget embutível.
**Passos:**
1. Console em React + TypeScript + Vite: grade com AG Grid atualizada por WebSocket, estado do mercado, suspensão e ajuste manual de preço, exposição por seleção e log de auditoria.
2. Widget de estatísticas e BetBuilder como Web Component em Lit, com tema configurável.
3. README com prints das telas.

**Testes:** Vitest nos componentes. Playwright de ponta a ponta: forçar um gol no gerador e conferir que as células ficam suspensas e depois atualizam. Teste de acessibilidade básica (axe).
**Aceite:** o console aguenta 100 partidas atualizando sem travar (medir FPS no Playwright ou no Chrome DevTools).
**Checkpoint:** mostre prints e o relatório do Playwright.

### Fase 10: CoPilot de IA
**Objetivo:** permitir montar apostas combinadas em linguagem natural.
**Passos:**
1. Serviço que recebe texto ("gol do camisa 9 e mais de 2,5 gols") e usa a API do Claude com tool calling para chamar o BetBuilder.
2. A chave da API fica só no `.env`. Limite de custo por dia configurável.

**Testes:** um conjunto de avaliação com 30 frases e a combinação esperada de cada uma, com acerto mínimo de 90%. Um teste garante que nenhuma odd na resposta deixa de vir de uma chamada de ferramenta. Frases inválidas ou contraditórias recebem uma recusa educada.
**Aceite:** o relatório de avaliação passa da meta, e o custo por pedido é registrado.
**Checkpoint:** mostre o relatório de avaliação e o custo médio.

### Fase 11: Observabilidade e testes de carga completos
**Objetivo:** ter números confiáveis de desempenho.
**Passos:**
1. Dashboards do Grafana versionados em `infra/otel/`: latência por etapa (p50, p95, p99), throughput, lag do Redpanda, CPU, memória e erros.
2. Cenários do k6: normal, pico (jogo grande com 10× apostas) e resistência (1 h).
3. Script `make report` que gera `docs/relatorio-desempenho.md` e um `metrics.json` com os números de cada etapa.

**Testes:** os thresholds do k6 viram testes. O relatório é gerado sem edição manual.
**Aceite:** o relatório mostra o p99 de cada etapa e identifica o gargalo.
**Checkpoint:** mostre o relatório e o `metrics.json`. Esse arquivo pode ser usado depois para atualizar a simulação animada do whiteboard com números reais.

### Fase 12: Deploy na nuvem
**Objetivo:** deixar uma demonstração no ar 24/7 e conseguir rodar benchmarks numa VM maior.
**Passos:**
1. **Demonstração 24/7:** Oracle Cloud Always Free, VM ARM Ampere A1. A cota gratuita caiu em 2026 para **2 OCPUs e 12 GB no total**. Não passe disso: se as instâncias ARM excederem a cota, a Oracle desativa todas. Use k3s, com uma versão reduzida da stack (o Grafana vai para o Grafana Cloud Free).
2. **Benchmark:** Terraform que cria uma VM maior, cobrada por hora, roda `make load` e `make report`, salva os resultados e **destrói a VM**. O provedor fica para um ADR (os preços da Hetzner subiram em 2026 e os planos baratos andavam indisponíveis; compare OVHcloud, Scaleway, netcup, DigitalOcean, Vultr e instâncias spot da AWS ou GCP).
3. Console e site no Netlify (o usuário já usa).
4. Secrets no GitHub Actions, nunca no repositório.

**Testes:** smoke test remoto (`make smoke ENV=oracle`). Confirmar que `terraform destroy` não deixa recurso pago para trás (listar recursos depois). Alerta no Grafana Cloud quando o p99 passar da meta.
**Aceite:** a URL pública da demonstração funciona e há um relatório de benchmark feito na VM paga, com o custo real anotado.
**Checkpoint:** mostre as URLs, o relatório e o custo.

---

## 7. Orçamento de memória sugerido (máquina de 16 GB)

| Serviço | Limite |
|---|---|
| Redpanda | 1,5 GB |
| Flink (JobManager + TaskManager) | 2 GB |
| ClickHouse | 1,5 GB |
| PostgreSQL | 512 MB |
| Redis | 256 MB |
| MinIO | 256 MB |
| grafana/otel-lgtm | 1 GB |
| MLflow + Dagster | 1 GB |
| Serviços em Rust (cada) | 128 a 256 MB |

Na VM gratuita da Oracle (12 GB) ou em máquinas com menos memória: Grafana no Grafana Cloud, MLflow e Dagster só sob demanda, e Kafka Streams no lugar do Flink se o ADR da Fase 5 indicar.

---

## 8. Riscos conhecidos

- **Cotas gratuitas mudam.** A Oracle cortou a cota ARM pela metade em 2026. Confira a cota atual antes da Fase 12.
- **ARM64:** teste as imagens Docker nas duas arquiteturas desde a Fase 1.
- **Latência medida no lugar errado:** nunca meça o caminho crítico usando serviços gerenciados em outro provedor. A meta de 2 ms vale dentro do sistema, não pela internet.
- **Curva do Rust:** se travar, registre em ADR e considere .NET 8 ou Go no motor, mantendo os testes de paridade.
- **Custos:** a VM de benchmark tem que ser destruída. Anote o custo de cada sessão.

---

## 9. Primeiro passo

Comece pela **Fase 0**. Antes de criar qualquer arquivo, confirme em uma mensagem curta:
1. que leu este documento e o `CLAUDE.md`;
2. as especificações da máquina (CPU, RAM, arquitetura, sistema operacional);
3. quais ferramentas da Fase 0 já estão instaladas;
4. qualquer ponto deste plano que pareça inviável na máquina.

Depois, execute a Fase 0 e envie o checkpoint.

---

## 10. Adendos aprovados durante a execução

| Data | Adendo | Onde está |
|---|---|---|
| 2026-12-10 | Medição de latência por usuário, teste de ruptura (`ws-ramp`), curva de capacidade, teste a partir de 3 regiões (custo aprovado antes) e Fase 13 condicional com gateways de borda por região. | `docs/adr/0005-carga-e-multirregiao.md` |
| 2026-12-10 | Fase 3 inclui um modelo desafiante de ML (LightGBM) comparado ao Dixon-Coles no MLflow por log-loss, RPS e calibração; o vencedor publica os parâmetros. ML também no risco (Fase 7). | `docs/adr/0006-machine-learning.md` |
| 2026-12-10 | README vivo: diagrama animado e simulador interativo gerados de um único manifesto da arquitetura, atualizados a cada fase e conferidos na CI. | `docs/adr/0007-readme-vivo.md` |
| 2026-12-11 | Fase 4 aceita com desvio: p99 < 2 ms comprovado na VM Linux da Fase 12. Diretriz permanente: priorizar desempenho (latência e throughput) em toda decisão. | `docs/adr/0009-motor-de-preco.md` |
| 2026-12-11 | Fase 5 aceita com desvio: gol → SUSPENSO com p99 < 5 ms sob carga comprovado na VM Linux da Fase 12. A máquina de estados de ao vivo roda dentro do motor; Flink sai do orçamento de memória. | `docs/adr/0010-ao-vivo-e-suspensao.md` |
| 2026-12-11 | O teste de integração de 500 partidas a 50× confere só entrega (sem perda, duplicação ou reordenação); o atraso do gerador (p99 < 50 ms) é medido no `make bench-latency` e comprovado na VM da Fase 12. | `docs/adr/0004-modelo-do-gerador.md` (atualização) |
| 2026-12-13 | Fase 6 aceita com desvio: p99 < 10 ms do evento até o cliente com 1.000 WebSockets comprovado na VM da Fase 12, com o k6 em outra máquina; localmente, `ws-1000` exige zero erros e zero buracos. WebSocket em JSON por padrão e Protobuf binário pelo subprotocolo. Correção da Fase 5: o motor publica cada transição de estado também em `prices.updates`. | `docs/adr/0011-api-de-distribuicao.md` |
