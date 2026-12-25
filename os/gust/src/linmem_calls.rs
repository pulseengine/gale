//! Calls into a dissolved object that addresses wasm memory as r11 + address.
//!
//! The object does not set r11, and to Rust r11 is an ordinary register, so every call
//! goes through a trampoline that sets it and puts the old value back. The base depends on
//! how the object was built: 0 with synth's `--native-pointer-abi`, else the address of
//! wasm address 0.
//! Arguments in registers only: a trampoline moves the stack, so an export with stack
//! arguments needs the form in iso_core.rs.

/// `linmem_calls!(base = "0"; "name" => "export", ...)`: link to `name`, call `export`.
macro_rules! linmem_calls {
    (base = $base:literal; $($name:literal => $export:literal),+ $(,)?) => {
        core::arch::global_asm!($(
            concat!(".pushsection .text.", $name, ",\"ax\",%progbits"),
            concat!(".global ", $name),
            ".thumb_func",
            concat!($name, ":"),
            "    push  {{r11, lr}}",
            concat!("    ldr   r11, =", $base),
            concat!("    bl    \"", $export, "\""),
            "    pop   {{r11, pc}}",
            "    .ltorg",
            ".popsection",
        )+);
    };
}
