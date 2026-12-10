# ADR 0005 – Capacidade, justiça por usuário e acesso de várias regiões

- **Status:** aceito em 2026-12-10. Entra nas Fases 6, 11 e 12; a Fase 13 é condicional ao resultado do teste multirregião. Nada pago roda sem aprovação do custo.
- **Data:** 2026-12-10

## Contexto

O usuário perguntou se o sistema precisa aguentar milhares de acessos simultâneos, de regiões diferentes, devolvendo as informações de forma praticamente instantânea **para cada usuário**, e se dá para testar até onde ele aguenta.

O que o plano já cobre:

| Fase | Teste                                                   | Meta                                                    |
| ---- | ------------------------------------------------------- | ------------------------------------------------------- |
| 6    | k6, 1.000 WebSockets simultâneos                        | zero erros; p99 do evento até o cliente < 10 ms (local) |
| 7    | k6, 500 apostas/s                                       | zero erros                                              |
| 8    | k6 no BetBuilder                                        | p99 < 20 ms sem cache e < 2 ms com cache                |
| 11   | cenários normal, pico (10× apostas) e resistência (1 h) | relatório com p99 por etapa e gargalo                   |
| 12   | VM de benchmark paga, criada e destruída por hora       | relatório na VM                                         |

O que **não** está coberto:

1. **Ponto de ruptura:** os testes verificam uma carga fixa. Nenhum aumenta a carga até descobrir onde o sistema quebra.
2. **Justiça por usuário:** um p99 global pode esconder um grupo de conexões sempre atrasadas (por exemplo, as que caem num núcleo de CPU sobrecarregado).
3. **Várias regiões:** tudo é medido na mesma máquina ou rede. A latência de usuários distantes não aparece.

## Proposta

### 1. Metas de serviço (SLOs) explícitas

| Medida                                           | Meta (local / mesma região)     |
| ------------------------------------------------ | ------------------------------- |
| Evento → frame enviado pela API, p99             | < 10 ms                         |
| p99 **de cada conexão**                          | < 25 ms para 99,9% das conexões |
| Buraco de sequência sem recuperação              | 0                               |
| Tempo até o primeiro snapshot após conectar, p99 | < 200 ms                        |
| Aposta (resposta, sem o atraso ao vivo), p99     | < 50 ms                         |

### 2. Medir cada usuário, e não só a média

- **Cliente k6:** cada cliente registra a latência de cada mensagem usando o `published_at` do servidor e corrige a diferença de relógio com ping/pong (estimativa no estilo NTP). Quando cliente e servidor rodam na mesma máquina, essa correção não é necessária.
- **Relatório:** a distribuição dos p99 por conexão (p50, p99 e pior 0,1% das conexões), além do p99 global.

### 3. Teste de capacidade (rampa até quebrar)

- **Cenário novo `ws-ramp`:** o número de conexões sobe em degraus (1k, 2k, 5k, 10k, 20k, 50k…) e cada degrau mantém taxa de eventos constante. O teste para quando um SLO estoura.
- **Resultado:** a curva "conexões × latência", o joelho da curva e o recurso que saturou primeiro (CPU da API, serialização do fan-out, rede, descritores de arquivo).
- **No Mac**, o número mostra a tendência, mas não a capacidade real: o k6 disputa CPU com o sistema e o Docker roda numa VM. **O número de verdade sai da VM da Fase 12**, com o k6 em outra máquina da mesma região.

### 4. Várias regiões: o que a física permite e a arquitetura ideal

A latência entre continentes não se otimiza com código. RTTs típicos:

| Trecho                | RTT típico |
| --------------------- | ---------- |
| São Paulo ↔ Virgínia  | ≈ 120 ms   |
| São Paulo ↔ Frankfurt | ≈ 200 ms   |
| Mesma região          | 1–2 ms     |

Por isso, a arquitetura ideal para usuários espalhados é:

- **Núcleo numa região só:** gerador, motor de preço, risco e liquidação, que são a fonte da verdade.
- **Gateways de borda por região:** WebSocket, sem estado de negócio. Cada um assina o fluxo de preços, mantém o snapshot em memória e atende os clientes da região. O cliente conecta no gateway mais próximo (GeoDNS ou anycast).
- **Latência que o usuário vê** = núcleo (< 2 ms) + replicação até a região (metade do RTT, uma vez para todos os clientes da região) + última milha do usuário. O fan-out para milhares de conexões acontece perto delas.
- **Apostas** vão para o núcleo, por consistência de risco. Ao vivo, o atraso de aceitação de 3 s domina, então o RTT extra não muda a experiência.

### 5. Como testar várias regiões

- **k6 de 3 regiões** (por exemplo América do Sul, América do Norte e Europa) contra:
  - (a) tudo numa região só;
  - (b) núcleo mais gateways regionais.
- **Relatório:** p50 e p99 por região, decompostos em núcleo, replicação e última milha.
- **Opções de execução:**
  - Grafana Cloud k6, cujo plano gratuito tem zonas de carga em várias regiões, mas poucas horas de VU por mês;
  - VMs pequenas criadas e destruídas pelo Terraform, como na regra da Fase 12.

**Isso gera custo, e o usuário aprova antes.**

## Onde entra no plano (se aprovado)

| Fase      | Acréscimo                                                                |
| --------- | ------------------------------------------------------------------------ |
| 6         | métrica por conexão no k6 + cenário `ws-ramp` (local, para tendência)    |
| 11        | SLOs acima no relatório + curva de capacidade + distribuição por usuário |
| 12        | capacidade real na VM paga + teste multirregião (a) e (b)                |
| 13 (nova) | gateway de borda regional, se o teste (a) mostrar que ele é necessário   |

## Consequências

- **Mais trabalho nas Fases 6, 11 e 12**, e talvez uma fase nova (13).
- **Custo extra na nuvem**, que precisa de aprovação.
- **A pergunta "aguenta quantos usuários, de onde, com que latência?"** passa a ter resposta com números medidos, e não estimados.
