# quant

**O que é:** os modelos que estimam a força dos times, a precificação de referência de todos os mercados e o pipeline que treina, compara, registra e publica os parâmetros.

**Por que existe:** o motor de preço (Fase 4) só avalia fórmulas com parâmetros prontos. Estimar esses parâmetros é trabalho pesado e fica aqui, fora do caminho crítico de latência.

## Como rodar

```bash
make up            # infraestrutura
make history       # 30 temporadas simuladas → Parquet no data lake (SEASONS=, HISTORY_SEED=)
make train         # Dixon-Coles × LightGBM → MLflow → Kafka + Valkey
open http://localhost:5050          # MLflow: runs, métricas e o modelo "champion"
uv run odds-recovery --seasons 60   # erro de recuperação das forças verdadeiras
uv run dagster dev -m odds_quant.pipeline   # o mesmo pipeline na interface do Dagster
```

## Do placar ao preço, com números

**1. Poisson.** Os gols de um time numa partida seguem uma lei de Poisson com média λ: P(k gols) = e^(−λ) λ^k / k!.

Exemplo da liga falsa: Lagoa Funda (casa) × Estrela Polar. Pela configuração, as médias são λ = 1,30 × 1,25 = 1,625 gols da casa e μ = 1,235 gols do visitante.

| Gols | 0 | 1 | 2 | 3 |
|---|---:|---:|---:|---:|
| Casa (λ = 1,625) | 0,1969 | 0,3200 | 0,2600 | 0,1408 |
| Fora (μ = 1,235) | 0,2908 | 0,3592 | 0,2218 | 0,0913 |

Com os dois independentes, P(1 x 0) = 0,3200 × 0,2908 = 0,0931. Somando todas as células da matriz de placares, sai cada mercado:

- **1X2:** casa vence 0,4648, empate 0,2445, fora 0,2907;
- **Mais de 2,5 gols:** 0,5447.

**2. Dixon-Coles.** Dixon e Coles (1997) escrevem as médias em escala logarítmica:

- log λ = c + h + ataque_casa + defesa_fora;
- log μ = c + ataque_fora + defesa_casa.

Os ataques somam zero, e as defesas também. Os parâmetros são estimados por **máxima verossimilhança** sobre o histórico. O modelo também corrige os quatro placares baixos (0 x 0, 1 x 0, 0 x 1, 1 x 1) por um fator τ com parâmetro ρ. Com ρ = −0,1, P(0 x 0) sobe de 0,0573 para 0,0688. Na nossa liga falsa, os gols são independentes, e o modelo estima ρ ≈ 0 (0,0035 na versão campeã), como deveria.

**3. Margem (regra 3).** A odd justa é 1/p. A plataforma cobra 6% de margem: as probabilidades implícitas passam a somar 1,06.

| Seleção | p justa | Odd justa | Proporcional | Power | Shin |
|---|---:|---:|---:|---:|---:|
| Casa | 0,4648 | 2,151 | 2,029 | 2,063 | 2,054 |
| Empate | 0,2445 | 4,090 | 3,859 | 3,786 | 3,800 |
| Fora | 0,2907 | 3,440 | 3,245 | 3,215 | 3,225 |

- **Proporcional:** multiplica todas as probabilidades por 1,06.
- **Power e Shin:** põem mais margem nos azarões, o que protege contra o viés favorito-azarão.

Depois de aplicar a margem, valem os limites da regra 4:

- nenhuma odd abaixo de 1,01;
- não se publica seleção com probabilidade menor que 0,4%.

**4. Ao vivo.** Só os gols que faltam são aleatórios. As taxas restantes são as pré-jogo vezes a fração de tempo que falta, ajustadas por cartões vermelhos (e, opcionalmente, pelo placar). O placar final é o atual mais os gols que faltam.

## Campeão e desafiante

| Modelo (6 temporadas de teste, 2.280 jogos) | RPS 1X2 | Log-loss 1X2 | Log-loss Mais/Menos 2,5 |
|---|---:|---:|---:|
| Taxas verdadeiras do gerador (melhor possível) | 0,21419 | 1,00932 | 0,67865 |
| **Dixon-Coles (campeão)** | **0,21458** | **1,01048** | **0,67898** |
| LightGBM (desafiante) | 0,21555 | 1,01317 | 0,68023 |

O LightGBM é pior por 0,00096 de RPS, com IC de 95% por bootstrap entre +0,00008 e +0,00188. O desafiante só vence se o intervalo inteiro ficar abaixo de zero, então o Dixon-Coles continua campeão. Faz sentido: o histórico vem de um processo quase igual ao do Dixon-Coles.

As três linhas são as métricas que o `make train` registra no MLflow (`oracle.*`, `dixon-coles.*` e `lightgbm.*`). Como o histórico é sintético, as taxas verdadeiras do gerador são conhecidas, e o oráculo mostra quanto falta para o melhor possível.

## Arquitetura

| Arquivo | Papel | Faz I/O? |
|---|---|---|
| `reference_pricing.py` | todos os mercados da regra 1, margens, ao vivo; **fonte da verdade da paridade com o Rust** | não |
| `dixon_coles.py` | verossimilhança com gradiente exato, ajuste L-BFGS-B, decaimento temporal | não |
| `challenger.py` | LightGBM com objetivo Poisson e features sem vazamento de futuro | não |
| `evaluation.py` | log-loss, RPS, calibração, bootstrap pareado e regra de promoção | não |
| `training.py` | separação temporal, comparação, tabela de taxas dos 380 confrontos, Protobuf e JSON | não |
| `history.py` | temporadas simuladas → Parquet no S3 | sim |
| `publishing.py` | MLflow (run + versão + alias `champion`), Kafka (`models.parameters`) e Valkey | sim |
| `pipeline.py` | assets do Dagster que ligam tudo | sim |

## Como testar

```bash
make test        # precificação (hypothesis), gradiente, ρ, avaliação, treino
make test-slow   # recuperação das forças: cada uma com erro < 5% (60 temporadas)
make test-infra  # pipeline completo: data lake → MLflow → Kafka e Valkey
```

## O que observar

- No MLflow, cada run tem as métricas dos dois modelos e o intervalo da diferença de RPS, e o artefato `parameters/pairs.json` traz as taxas.
- O tópico `models.parameters` é compactado e guarda só a última versão de cada modelo.
- O Valkey guarda `model:params:odds-score-model:current` e cada versão em `...:v<N>`.
