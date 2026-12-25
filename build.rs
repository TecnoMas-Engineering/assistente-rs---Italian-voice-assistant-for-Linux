// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TecnoMas Engineering (Riccardo Masiero)

// Percorsi in cui l'eseguibile cerca le librerie di sherpa-onnx:
// - accanto a se stesso (target/release, target/debug)
// - /usr/lib/assistente-rs quando e' installato con il pacchetto .deb
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib/assistente-rs");
    }
}
