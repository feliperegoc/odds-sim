# odds-proto

**O que é:** o código Python gerado a partir dos contratos em `proto/`.

**Por que existe:** os serviços só trocam mensagens Protobuf. Este pacote deixa as mensagens tipadas disponíveis para qualquer serviço Python do workspace (`from oddsim.v1 import match_event_pb2`).

**Como gerar:** `make proto`. O código gerado (`*_pb2.py`, `*_pb2.pyi`) não vai para o repositório, porque é sempre gerado a partir do `proto/`.
