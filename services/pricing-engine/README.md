# pricing-engine

**O que é:** o motor de preço, em Rust. Ele recalcula as odds a cada evento da partida.

**Por que existe:** está no caminho crítico de latência (meta de p99 < 2 ms) e por isso usa uma linguagem sem garbage collector.

**Situação:** só o esqueleto e um teste trivial (Fase 0). O motor de verdade chega na Fase 4.

**Como testar:** `make test-rs`.
