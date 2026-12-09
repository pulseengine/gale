/* gust_f100_failsafe (gale#573): the F100 IO-path image is gated against the 4,096 B
 * RAM window, 0x20000000..0x20001000. The stack starts at the top of that window
 * and grows down onto the statics, so .data + .bss + .uninit plus the stack
 * reserve must fit below it. build.rs applies this script to that bin only.
 *
 * F100_STACK_RESERVE is DECLARED, NOT MEASURED: no stack-depth analysis of the
 * image exists yet (gale#573 follow-up). Do not shrink it to make an image fit.
 * `cargo xtask f100-fit` links two planted images (4,096 B, and 3,073 B = one
 * byte over 4,096 - F100_STACK_RESERVE) and requires this ASSERT's text in both
 * failures, so the check, and the reserve in it, are shown to bite. The xtask
 * reads F100_STACK_RESERVE from the image, so its limit is this limit. */
F100_STACK_RESERVE = 1024;
_stack_start = 0x20001000;
ASSERT(_stack_start >= __euninit + F100_STACK_RESERVE, "gust_f100_failsafe: .data+.bss+.uninit plus the declared stack reserve do not fit the 4096 B window");
