# ADR 0011 – API de distribuição

- **Status:** proposto (aguardando aprovação da Fase 6)
- **Data:** 2026-12-11

## Contexto

A Fase 6 entrega as odds aos sportsbooks por REST e WebSocket, com margem, limites e catálogo próprios de cada cliente (regra 7), OAuth2 client credentials e Envoy com rate limit por cliente. As metas são do ADR 0005: 1.000 WebSockets sem erros e p99 do evento até o frame enviado abaixo de 10 ms, medido dentro da rede do Compose (ocorrência 15). A diretriz permanente é priorizar desempenho (ADR 0009).

O que já existe e muda o desenho:

- o motor publica em `prices.updates` a **probabilidade justa** de cada seleção, além da odd com a margem padrão. A API pode aplicar a margem de cada cliente sem refazer o modelo;
- o estado dos mercados vem em `markets.control`, com uma sequência própria, separada da sequência de preços;
- o Valkey (`odds:price:{match_id}`) guarda só a odd com margem padrão e a sequência de preços. Não tem probabilidade justa nem estado.

## Decisão

1. **Serviço `services/distribution-api`, em Rust** (axum, tokio, rdkafka), no mesmo workspace do motor, com imagem amd64/arm64.
2. **Livro em memória em cada instância.** A API lê `prices.updates` e `markets.control` de todas as partições, sem grupo de consumidores, porque cada instância precisa de todas as partidas. O caminho de um evento até o frame não passa por Valkey nem Postgres. É o mesmo desenho dos gateways de borda do ADR 0005, então a Fase 13 reaproveita o serviço.
3. **Partida inicial sem lacuna** (núcleo puro em `crates/odds-book`, módulo `live`, com testes de propriedade):
   - **Releitura para trás:** a API começa a ler os tópicos `lookback` segundos **antes do agora** (`offsets_for_times`), carrega o Valkey e só então aplica o que leu, em ordem. Ler a partir do fim, como no rascunho, deixava lacuna sempre que o Valkey estivesse atrás do motor no momento da carga, o que é normal, porque o Valkey é gravado fora do caminho crítico.
   - **Regras de aplicação:** um **snapshot sempre vale**, porque substitui o livro inteiro. Isso é necessário porque a sequência do motor **recua** quando ele restaura um checkpoint (ADR 0010). Um delta vale só se for o próximo da sequência; um já visto é descartado; um salto marca a partida como inválida (nada é servido) até o próximo snapshot. O estado vale pelo `changed_at`. Partidas com `_valid = 0` no Valkey não são usadas até um snapshot.
   - **Segunda leitura do Valkey:** uma vez, depois de passada a janela de releitura. Ela cobre o que nenhuma sequência revela quando a leitura começou tarde demais: atualizações perdidas sem nenhum preço depois e comandos de estado perdidos. Isso evita servir ABERTO com a partida SUSPENSA. Se o Valkey tem um livro válido à frente do da API, a API adota o dele; o estado mais novo pelo horário vence.
   - **Limitação conhecida:** um reinício do motor exatamente durante a partida da API pode fazer um livro antigo do Valkey parecer à frente, porque a sequência recua. Por isso a segunda leitura acontece só na partida da API. Um identificador de época do motor no `PriceUpdate` eliminaria esse caso; fica para quando a API tiver mais de uma instância (Fase 12).
   - **Livro no Valkey** (`odds:book:<match_id>`, substitui `odds:price`; o formato fica em `crates/odds-book`, módulo `format`, usado pelo motor para gravar e pela API para ler): um campo por seleção com `probabilidade justa;odd;retirada`, mais `_sequence`, `_valid`, `_state` e `_state_at_ns`. O estado vale pelo horário, porque motor e trader numeram seus comandos em sequências separadas.
   - **Sem livro velho que pareça atual:** a tarefa do Valkey no motor esvazia a fila numa cópia própria do livro de cada partida e grava só o que mudou, numa transação por partida. Depois de uma falha de gravação, regrava tudo. Uma atualização descartada vira lacuna de sequência e marca a partida `_valid = 0`. Antes, o sink descartava ou perdia atualizações e deixava odds velhas com `_sequence` nova (ocorrência 23).
     3a. **Dados da partida (`/fixtures`, widget da Fase 9):** a API também lê `match.events`, fora do caminho dos clientes, desde `fixtures_lookback` antes do agora (padrão 3 h, o mesmo prazo de inatividade do motor). Cada evento traz os ids dos times, o placar e o relógio, então o livro de partidas se reconstrói sozinho, sem tocar no motor, no Valkey ou no Postgres. O volume é pequeno: dezenas de eventos por partida. Eventos repetidos ou antigos são descartados pela sequência do evento. Foi a opção A da consulta ao usuário (2026-12-11), sem a parte de o motor gravar esses dados no Valkey, que se mostrou desnecessária. As alternativas eram pôr placar e minuto em todo `PriceUpdate`, o que aumenta toda mensagem do caminho crítico, ou criar uma tabela no Postgres com um serviço novo.

4. **Uma sequência por partida, da API para o cliente.** O cliente recebe preço e estado numa só sequência crescente por partida, numerada pela instância da API. O snapshot traz a sequência atual. Se o cliente vê um buraco, pede um snapshot novo daquela partida. Se reconectar em outra instância, a sequência recomeça a partir de um snapshot.
5. **Margem, limites e catálogo na saída.** A odd de cada cliente é calculada a partir da probabilidade justa, com o método do cliente: proporcional por padrão, power ou Shin opcionais. Usa as mesmas funções de `pricing-core`, cobertas por proptest: soma das implícitas = 1 + margem, com tolerância de 1e-6. Valem a odd mínima de 1,01 e a probabilidade mínima de 0,4%. O catálogo filtra mercados e ligas. A margem vale sobre as seleções **oferecidas**: as retiradas (o motor retira as abaixo de 0,4%) ficam de fora, e as probabilidades justas das demais são renormalizadas para somar 1 antes da margem. Elas podem não somar 1 exatamente no livro, porque o motor só reenvia uma seleção quando a odd mexe. Quando a margem pediria uma odd abaixo do piso (favorito muito forte), a odd fica no piso e a soma fica abaixo de 1 + margem, como no motor (`services/distribution-api/src/margin.rs`).
6. **Fan-out por perfil, não por conexão.** Clientes com a mesma margem, o mesmo método e o mesmo catálogo formam um perfil. Cada mensagem é calculada e serializada uma vez por perfil e formato e compartilhada (`Bytes`) entre as conexões. O custo cresce com o número de perfis, não com o de conexões. Um cliente lento tem fila limitada; se ela encher, a conexão é fechada com um código que manda o cliente reconectar e pedir snapshot. Nunca se descarta uma mensagem em silêncio.
7. **Formato (decisão do usuário):** JSON por padrão e Protobuf binário para quem pedir o subprotocolo `oddsim.v1.proto`. As mensagens do WebSocket (snapshot, delta, estado, heartbeat, pedido de snapshot, erro) ficam em `proto/oddsim/v1/distribution.proto`, e o JSON segue o mapeamento JSON oficial do Protobuf. Os dois formatos saem do mesmo contrato e passam por `buf lint` e `buf breaking`. O k6 mede os dois.
8. **Autenticação:** `POST /oauth/token` com client credentials. O segredo fica no Postgres com hash Argon2id. O token é um JWT EdDSA (Ed25519) assinado localmente, com validade de 15 minutos e a identificação do cliente. O WebSocket se autentica pelo header `Authorization`, verificado no handshake; um token vencido fecha a conexão com um código próprio.
9. **REST:** `/fixtures`, `/markets?match_id=` e `/clients/{id}/config`, este só para o próprio cliente. A especificação OpenAPI é gerada do código (utoipa), versionada em `docs/api/openapi.json` e conferida na CI: precisa ser válida e estar em dia com o código. As respostas dos testes de integração são validadas contra ela.
10. **Envoy na frente, com rate limit por cliente:** o Envoy valida o JWT (`jwt_authn`, mesma chave pública) e põe o `client_id` num header. O rate limit é **local** (`local_ratelimit`), com um balde por valor desse header. Isso evita um serviço de rate limit global com Redis, que só faz falta com várias instâncias do Envoy (Fase 12). O limite vale para o REST e para a abertura de WebSockets, não para as mensagens já dentro de uma conexão.
    - **A confirmar na implementação:** criar baldes por valor de header sem listar os valores antes depende do suporte a descritores dinâmicos na versão do Envoy usada. Se não houver, a configuração do Envoy é gerada a partir da tabela de clientes, com um descritor fixo por cliente.
11. **Medição:** a API mede o tempo do evento até o frame entregue ao socket, usando `source_event_created_at`, num histograma do OpenTelemetry por formato. Cada frame leva esse horário, para o k6 medir por conexão (ADR 0005). Toda medição de latência roda dentro da rede do Compose.
12. **Memória:** API com 192 MB e Envoy com 128 MB, como no orçamento do ADR 0001.

## Alternativas descartadas

- **Ler o Valkey a cada mensagem ou a cada conexão:** acrescenta um salto de rede ao caminho e não traz a probabilidade justa.
- **Grupo de consumidores do Kafka dividindo as partições entre instâncias:** cada instância só veria parte das partidas, e o cliente precisa de todas.
- **Serializar por conexão:** com 1.000 conexões, o custo de serialização se multiplica por 1.000. Por perfil, ele se multiplica pelo número de perfis, que é pequeno.
- **Rate limit global (serviço `ratelimit` + Valkey):** mais uma peça para operar sem ganho com uma instância de Envoy. Volta a ser considerado na Fase 12, se houver mais de uma.

## Consequências

- O motor ganha uma mudança pequena, fora do caminho crítico: o Valkey passa a guardar probabilidade justa, estado e sequência de estado.
- A API mantém em memória o livro de todas as partidas ao vivo, alguns MB com centenas de partidas. Uma instância nova fica pronta depois de ler o Valkey.
- A sequência vista pelo cliente é da instância da API, não do motor. Isso fica documentado para os sportsbooks.
