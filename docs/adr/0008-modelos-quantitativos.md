# ADR 0008 – Modelos quantitativos, publicação dos parâmetros e MLflow (Fase 3)

- **Status:** proposto (aguardando aprovação da Fase 3)
- **Data:** 2026-12-10

## Decisões

1. **Parametrização do Dixon-Coles:** log λ = c + h + aᵢ + dⱼ e log μ = c + aⱼ + dᵢ, com ataques e defesas somando zero. É a mesma forma multiplicativa do gerador, o que permite comparar o estimado com o verdadeiro. O ajuste é feito por L-BFGS-B com gradiente exato, conferido contra diferenças finitas, e ρ fica limitado a [−0,25; 0,25].
2. **Critério "erro abaixo de 5%":** cada um dos 40 parâmetros (ataque e defesa de 20 times), e não só a média, tem que ficar a menos de 5% do valor verdadeiro.
   - Com 25 temporadas, o erro máximo foi de 6,6%. Com 60 temporadas (22.748 jogos), foi de 3,5%, e o teste usa 60.
   - A base e o mando de campo ficam a menos de 3%.
   - O erro cai com a raiz do volume de dados, então mais dados reduzem o erro, mas não o eliminam.
3. **Precificação de referência:**
   - **Pênalti e VAR:** ficam fora do modelo de placar. O gerador já embute os dois na taxa calibrada.
   - **Handicap asiático:** em linha inteira, o empate devolve a aposta (push). O preço dos dois lados é calculado sobre os resultados sem push, e a probabilidade de push sai à parte.
   - **"Jogador marca":** usa desbaste de Poisson, P = 1 − exp(−participação × taxa restante do time).
   - **Ao vivo:** a correção τ só vale antes do apito inicial.
   - **Shin:** a margem máxima que ele consegue gerar é (Σ√p)² − 1. Num mercado quase decidido, acima disso, o cálculo volta ao método proporcional.
   - **Margem efetivamente zero:** quando 1 + m arredonda para 1 em ponto flutuante, nenhuma margem é aplicada.
4. **Os parâmetros saem como tabela de taxas dos 380 confrontos ordenados**, mais o ρ, e não como as forças de cada time. O motor (Fase 4) precifica qualquer confronto sem saber se o campeão é o Dixon-Coles ou o LightGBM.
5. **Protobuf no tópico, JSON no armazenamento:**
   - **Conflito:** o handoff pede "JSON versionado num tópico", mas o `CLAUDE.md` exige Protobuf em toda mensagem entre serviços.
   - **No tópico:** a mensagem nova `oddsim.v1.ModelParameters` vai para `models.parameters`, compactado e com o nome do modelo como chave.
   - **JSON versionado:** fica no Valkey (`model:params:<nome>:current` e `:v<N>`) e como artefato no MLflow (`parameters/pairs.json`).
6. **Campeão e desafiante (ADR 0006):** o LightGBM usa a API nativa (`lgb.train`), o que evita depender do scikit-learn. A promoção exige que o IC de 95% por bootstrap pareado da diferença de RPS fique inteiro abaixo de zero.
   - **Resultado atual:** o Dixon-Coles fica a 0,0004 de RPS do oráculo, e o LightGBM perde por 0,00096 (IC entre +0,00008 e +0,00188).
7. **MLflow 3.18.1 em contêiner próprio** (`infra/mlflow`, base multi-arquitetura, construída nas duas plataformas pela CI). O backend é um banco `mlflow` no Postgres, e os artefatos ficam no bucket `mlflow-artifacts`, servidos pelo próprio servidor.
   - **Executor de jobs desligado:** com ele ligado, o serviço passava de 1 GB e era morto pelo limite de memória. Desligado (`MLFLOW_SERVER_ENABLE_JOB_EXECUTION=false`), fica em cerca de 360 MiB, com limite de 512 MiB.
   - **Porta 5050 no host:** a 5000 é do AirPlay no macOS.
   - **Driver explícito:** a URI usa `postgresql+psycopg2://`.
8. **Dagster sem daemon:** o `make train` materializa os assets dentro do próprio processo, e o `dagster dev` só é usado para ver o pipeline na interface. Isso evita mais um serviço residente.
9. **O nome do pacote Python é `odds_quant`.** A pasta `quant/` na raiz virava um namespace package e escondia um pacote chamado `quant`.
10. **LightGBM no macOS precisa de `libomp`** (Homebrew). O `make doctor` verifica isso.

## Consequências

- **Paridade:** a Fase 4 tem uma referência determinística para comparar o Rust com 10.000 estados aleatórios.
- **Teste de integração isolado:** ele usa histórico e modelo próprios (`TRAIN_HISTORY_ID`, `TRAIN_MODEL_NAME`) e não mexe no modelo real.
- **Orçamento de memória:** o perfil `quant` usa cerca de 360 MiB, abaixo do 1 GB previsto no ADR 0001.
