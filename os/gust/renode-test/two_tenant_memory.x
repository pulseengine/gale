/* gust_two_tenant on Renode (gust_two_tenant.repl): 256 KiB flash at 0x0, 320 KiB SRAM.
 * `cargo xtask renode-two-tenant build` links both arms with THIS file as os/gust/memory.x
 * and restores the original afterwards (memory.x is found through the linker's working
 * directory, so an extra -T cannot replace it). The SRAM size is the image's layout:
 * tenant A's 64 KiB memory at 0x2001_0000, tenant B's at 0x2003_0000 (build.rs
 * --section-start), and the stack in its own 64 KiB region at 0x2004_0000..0x2005_0000,
 * above every tenant. The default os/gust/memory.x (64 KiB RAM) cannot hold this image. */
MEMORY
{
  FLASH : ORIGIN = 0x00000000, LENGTH = 256K
  RAM   : ORIGIN = 0x20000000, LENGTH = 320K
}
