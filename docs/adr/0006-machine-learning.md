# ADR 0006 – Onde o machine learning entra

- **Status:** aceito em 2026-12-10 (escolha do usuário: modelo base + 1 desafiante na Fase 3)
- **Data:** 2026-12-10

## Contexto

O usuário perguntou se o projeto tem espaço para machine learning. Duas regras do handoff limitam onde ele pode entrar:

- o caminho crítico (gerador → Redpanda → motor → API) precisa de latência previsível abaixo de 2 ms;
- os modelos treinam fora desse caminho e só mandam parâmetros ao motor (seção 2).

## Decisão

1. **Nenhum modelo de ML roda no caminho crítico.** O motor em Rust só avalia fórmulas fechadas (Poisson e Dixon-Coles) com parâmetros prontos. Assim a latência fica previsível, e a paridade com a referência em Python fica testável.
2. **Fase 3: campeão e desafiante.**
   - **Campeão (base):** Dixon-Coles. É aprendizado estatístico: estima o ataque e a defesa de cada time por máxima verossimilhança, a partir do histórico.
   - **Desafiante:** LightGBM. Prevê a taxa de gols de cada lado a partir de features (forças estimadas, forma recente, casa/fora, cartões recentes), com perda Poisson. Para virar preço, a taxa prevista entra na mesma fórmula de placar, então o motor não muda.
   - **Comparação no MLflow:** as métricas são próprias para probabilidade (log-loss e RPS do 1X2, log-loss do Mais/Menos 2,5 e erro de calibração), medidas num conjunto de teste separado no tempo. O vencedor é registrado como `champion` no Model Registry e publica os parâmetros.
   - **Regra de promoção:** o desafiante só vence se melhorar o RPS além do intervalo de confiança calculado por bootstrap. Sem isso, o campeão fica.
3. **Fases seguintes (sem custo de latência):**
   - **Fase 7, risco:** classificar apostadores profissionais ("sharps") pelo CLV e pelo padrão de apostas, o que ajusta o fator de stake.
   - **Fases 7 e 11, anomalias:** detectar volume de apostas fora do padrão por mercado.
   - **Fase 10, CoPilot:** o modelo de linguagem só interpreta o texto. A odd sempre vem da API (regra 12).

## Consequências

- Mais dependências no grupo `quant`: LightGBM, MLflow e Dagster.
- O LightGBM tem wheel para arm64 e amd64, e não precisa de GPU.
- Os testes da Fase 3 cobrem os dois modelos e a regra de promoção.
- Hoje o "histórico" vem do nosso gerador, cujos parâmetros verdadeiros são conhecidos. Isso permite medir quanto cada modelo erra de verdade, o que um dado real não permitiria.
