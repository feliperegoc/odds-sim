# AGENTS.md – instruções para qualquer agente de IA neste repositório

Este arquivo existe para agentes que não leem o `CLAUDE.md` (Codex, Cursor, Copilot, Gemini e outros). As regras são as mesmas.

## Antes de escrever qualquer código

1. Leia `CLAUDE.md`: regras permanentes, comandos e convenções.
2. Leia `docs/ESTADO-ATUAL.md`: o roteiro em vigor de todas as fases, o passo atual, o que já foi verificado, o **próximo passo exato** e o registro de ocorrências (problemas que já mudaram o plano; não os repita).
3. Leia em `HANDOFF.md` o § 0 (como trabalhar), o § 4 (regras de negócio) e a seção da fase atual.
4. Leia os ADRs citados no estado atual (`docs/adr/`). Não reabra decisões já registradas sem perguntar.

## Regras que mais causam erro quando ignoradas

- Uma fase por vez; não avance sem aprovação do usuário.
- Nada está pronto sem teste passando; mostre a saída real. Bug: primeiro um teste que falha, depois a correção.
- Código, nomes e commits em inglês; READMEs, ADRs e mensagens ao usuário em português.
- Mensagens entre serviços só em Protobuf (`proto/`), com `make proto-lint` e `make proto-breaking`.
- O README tem trechos gerados: edite `docs/architecture/*.yaml` e rode `make docs`.
- Desempenho vem primeiro em toda decisão do caminho crítico (ADR 0009).
- Nunca commite segredos; o `.env` fica fora do git.

## Ao parar (fim da sessão, limite de uso, troca de agente)

Atualize `docs/ESTADO-ATUAL.md` (o que está feito, o que está pela metade, o próximo passo exato), faça commit na branch da fase e dê push. Se algo mudou o plano, registre no registro de ocorrências e ajuste os passos das fases afetadas.
