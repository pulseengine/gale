;; REQ-OS-MPU-001's two-tenant module: two memories, neither able to grow. Compiled by
;; `cargo xtask renode-two-tenant build` with the pinned synth (--relocatable
;; --embedder-data-init) and linked into gust_two_tenant. Tenant A's code (a_*) addresses
;; only memory $a; a_escape is a_store under another name, called with the offset that
;; lands on tenant B's base.
(module
  (memory $a 1 1)
  (memory $b 1 1)
  (data $da (memory $a) (i32.const 0) "tenant-A")
  (data $db (memory $b) (i32.const 0) "tenant-B")
  (func (export "a_store") (param i32 i32) (i32.store $a (local.get 0) (local.get 1)))
  (func (export "a_load")  (param i32) (result i32) (i32.load $a (local.get 0)))
  (func (export "b_store") (param i32 i32) (i32.store $b (local.get 0) (local.get 1)))
  (func (export "b_load")  (param i32) (result i32) (i32.load $b (local.get 0)))
  (func (export "a_escape") (param i32 i32) (i32.store $a (local.get 0) (local.get 1))))
