//! M27 verification test #1:
//! `test_wasm_instrumenter_cli_produces_valid_module`.
//!
//! Drives the `ct-instrument` binary against a known WAT source,
//! asserts the produced output is a structurally valid WASM module
//! (parseable by both `walrus` and `wasmparser`), and asserts the
//! expected `__ct_emit_*` imports appear in the result.

use std::path::PathBuf;
use std::process::Command;

fn binary_path() -> PathBuf {
    // Cargo sets CARGO_BIN_EXE_<binname> for the test target.
    PathBuf::from(env!("CARGO_BIN_EXE_ct-instrument"))
}

#[test]
fn test_wasm_instrumenter_cli_produces_valid_module() {
    // 1. Compile a small "hello"-equivalent WAT to a temporary
    //    .wasm input the CLI can consume.
    let tmp = tempdir_via_env();
    let input_path = tmp.join("hello.wasm");
    let output_path = tmp.join("hello.instrumented.wasm");

    let wat_source = r#"
        (module
          (memory (export "mem") 1)
          (func (export "hello") (param $addr i32) (param $val i32)
            local.get $addr
            local.get $val
            i32.store))
    "#;
    let bytes = wat::parse_str(wat_source).expect("input WAT must compile");
    std::fs::write(&input_path, &bytes).expect("write input");

    // 2. Invoke the CLI.
    let output = Command::new(binary_path())
        .arg(&input_path)
        .arg("-o")
        .arg(&output_path)
        .output()
        .expect("ct-instrument binary must be invocable");
    assert!(
        output.status.success(),
        "ct-instrument failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(output_path.exists(), "output WASM not written");

    // 3. Verify the output is structurally valid via wasmparser
    //    (a clean-room walker independent of the walrus
    //    round-trip we already exercised in unit tests).
    let instrumented = std::fs::read(&output_path).expect("read output");
    let mut validator = wasmparser::Validator::new();
    validator
        .validate_all(&instrumented)
        .expect("instrumented module must validate per WASM 2.0 spec");

    // 4. Verify the expected hook imports appear.
    let parser = wasmparser::Parser::new(0);
    let mut hooks_seen = std::collections::BTreeSet::new();
    for payload in parser.parse_all(&instrumented) {
        if let Ok(wasmparser::Payload::ImportSection(reader)) = payload {
            // wasmparser 0.245 groups imports via the compact-imports
            // proposal — flatten with `into_imports_with_offsets`.
            for entry in reader.into_imports_with_offsets() {
                let (_, import) = entry.expect("well-formed import");
                if let wasmparser::TypeRef::Func(_) = import.ty {
                    hooks_seen.insert(import.name.to_string());
                }
            }
        }
    }
    for expected in [
        "__ct_emit_call",
        "__ct_emit_return",
        "__ct_emit_realm_boundary",
        "__ct_correlation_token",
        "__ct_emit_i32",
        "__ct_emit_i64",
        // M52: floats cross as their integer bit pattern, so a
        // JavaScript host never performs a lossy `Number` conversion
        // on a NaN payload.  See `hooks.rs`, "Why the float hooks
        // carry integers".
        "__ct_emit_f32_bits",
        "__ct_emit_f64_bits",
    ] {
        assert!(
            hooks_seen.contains(expected),
            "hook import missing: {expected}; saw: {hooks_seen:?}"
        );
    }
}

fn tempdir_via_env() -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "codetracer-wasm-instrumenter-cli-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("create temp dir");
    base
}

/// `--config` with a file that names only `host_module_name` must
/// succeed and rewrite the module so its hook imports come from
/// that host. A run that never happens, or that silently keeps the
/// default `__codetracer` module, fails this test.
#[test]
fn cli_config_file_with_one_key_overrides_that_default() {
    let tmp = unique_tempdir("partial-config");
    let input_path = tmp.join("hello.wasm");
    let output_path = tmp.join("hello.instrumented.wasm");
    let config_path = tmp.join("partial.toml");

    let wat_source = r#"
        (module
          (func (export "hello")))
    "#;
    let bytes = wat::parse_str(wat_source).expect("input WAT must compile");
    std::fs::write(&input_path, &bytes).expect("write input");
    std::fs::write(&config_path, "host_module_name = \"partial_config_host\"\n")
        .expect("write config");

    let output = Command::new(binary_path())
        .arg(&input_path)
        .arg("-o")
        .arg(&output_path)
        .arg("--config")
        .arg(&config_path)
        .arg("--no-manifest")
        .output()
        .expect("ct-instrument binary must be invocable");
    assert!(
        output.status.success(),
        "ct-instrument --config with one key failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        output_path.exists(),
        "instrumented WASM was not written; the command did not complete"
    );

    let instrumented = std::fs::read(&output_path).expect("read output");
    let parser = wasmparser::Parser::new(0);
    let mut host_modules = std::collections::BTreeSet::new();
    let mut hook_names = std::collections::BTreeSet::new();
    for payload in parser.parse_all(&instrumented) {
        if let Ok(wasmparser::Payload::ImportSection(reader)) = payload {
            for entry in reader.into_imports_with_offsets() {
                let (_, import) = entry.expect("well-formed import");
                if let wasmparser::TypeRef::Func(_) = import.ty {
                    host_modules.insert(import.module.to_string());
                    hook_names.insert(import.name.to_string());
                }
            }
        }
    }
    assert!(
        hook_names.contains("__ct_emit_call"),
        "instrumented module is missing hook imports; saw {hook_names:?}"
    );
    assert_eq!(
        host_modules,
        std::collections::BTreeSet::from(["partial_config_host".to_string()]),
        "host_module_name from the one-key config file did not take effect; saw {host_modules:?}"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

fn unique_tempdir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "codetracer-wasm-instrumenter-cli-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&base).expect("create temp dir");
    base
}
