//! M27 verification tests #2 + #3:
//!
//! - `test_wasm_recorder_runtime_emits_store_events` — a module
//!   executing a known sequence of `i32.store` instructions emits
//!   one store event per store.
//! - `test_wasm_recorder_runtime_emits_realm_crossing_events` —
//!   every JS↔WASM call site produces a recorded boundary event
//!   with a correlation token.
//! - `test_shared_memory_and_atomics_are_refused_with_a_diagnostic`
//!   and its two companions — a module that uses shared memory or an
//!   atomic instruction is refused when it is instrumented, naming
//!   the construct, rather than recorded and rejected at replay.
//!
//! The verification is performed against the `codetracer-wasm-stub-host`
//! event recorder which walks the instrumented module's IR
//! deterministically. A follow-on test bundle runs the same
//! modules through a real WASM runtime — see
//! `crates/codetracer-wasm-stub-host/tests/parity.rs` for the
//! cross-modality parity check (#4).

use codetracer_wasm_instrumenter::{Pipeline, PipelineConfig};
use codetracer_wasm_stub_host::{record_instrumented, Event};

fn instrument_with(wat: &str, config: PipelineConfig) -> Vec<u8> {
    let original = wat::parse_str(wat).expect("input WAT must compile");
    Pipeline::with_config(config)
        .run_bytes(&original)
        .expect("pipeline must succeed")
}

/// The production rewrite: boundary-only, per spec §§ 1–3.
fn instrument_wat(wat: &str) -> Vec<u8> {
    instrument_with(wat, PipelineConfig::default())
}

/// The withdrawn interior model, asked for explicitly.
///
/// M36 took the store pass off the default path (spec §§ 2, 11) but
/// left it reachable behind the flag, so the two tests that cover it
/// now say so. Nothing about what the pass emits changed — only who
/// asks for it.
fn instrument_wat_with_stores(wat: &str) -> Vec<u8> {
    instrument_with(
        wat,
        PipelineConfig {
            instrument_stores: true,
            ..PipelineConfig::default()
        },
    )
}

#[test]
fn test_wasm_recorder_runtime_emits_store_events() {
    // Four distinct i32.store instructions: the module writes
    // four i32 values to ascending byte offsets in the default
    // memory.
    let wat = r#"
        (module
          (memory (export "mem") 1)
          (func (export "fill")
            ;; *(addr=0)  = 0xaa
            i32.const 0
            i32.const 0xaa
            i32.store

            ;; *(addr=4)  = 0xbb
            i32.const 4
            i32.const 0xbb
            i32.store

            ;; *(addr=8)  = 0xcc
            i32.const 8
            i32.const 0xcc
            i32.store

            ;; *(addr=12) = 0xdd
            i32.const 12
            i32.const 0xdd
            i32.store))
    "#;
    let instrumented = instrument_wat_with_stores(wat);
    let events = record_instrumented(&instrumented).expect("walk");

    let writes: Vec<&Event> = events
        .iter()
        .filter(|e| matches!(e, Event::Write { .. }))
        .collect();
    assert_eq!(
        writes.len(),
        4,
        "expected one store event per store; saw {:?}",
        writes
    );
    for w in writes {
        assert!(
            matches!(w, Event::Write { size: 4, .. }),
            "expected size=4 for i32.store; saw {w:?}"
        );
    }
}

#[test]
fn test_wasm_recorder_runtime_emits_store_events_mixed_widths() {
    // Mixed-width stores: i32, i64, f32, f64, and sized variants.
    let wat = r#"
        (module
          (memory (export "mem") 1)
          (func (export "mixed")
            i32.const 0
            i32.const 0x55
            i32.store8         ;; size 1

            i32.const 0
            i32.const 0x5555
            i32.store16        ;; size 2

            i32.const 0
            i64.const 0x55555555_55555555
            i64.store          ;; size 8

            i32.const 0
            f32.const 1.5
            f32.store          ;; size 4

            i32.const 0
            f64.const 2.5
            f64.store))        ;; size 8
    "#;
    let instrumented = instrument_wat_with_stores(wat);
    let events = record_instrumented(&instrumented).expect("walk");
    let sizes: Vec<u32> = events
        .iter()
        .filter_map(|e| match e {
            Event::Write { size, .. } => Some(*size),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, vec![1, 2, 8, 4, 8], "mixed-width store sizes wrong");
}

#[test]
fn test_wasm_recorder_runtime_emits_realm_crossing_events() {
    // One imported function (`env.callback`); one exported
    // function (`run`) that calls it twice. The expected event
    // shape per call to the import is:
    //
    //   Call(import, 0) → RealmBoundary(enter, import, 0)
    //   Return(import, 0) → RealmBoundary(leave, import, 0)
    //
    // The exported function wrap adds:
    //
    //   Call(export, 0) → RealmBoundary(enter, export, 0) [entry]
    //   Return(export, 0) → RealmBoundary(leave, export, 0) [exit]
    let wat = r#"
        (module
          (import "env" "callback" (func $cb (param i32)))
          (func (export "run") (param $arg i32)
            local.get $arg
            call $cb
            local.get $arg
            call $cb))
    "#;
    let instrumented = instrument_wat(wat);
    let events = record_instrumented(&instrumented).expect("walk");

    // Every JS↔WASM call produces a RealmBoundary pair. We assert
    // both halves of every boundary appear, paired in order.
    let boundaries: Vec<&Event> = events
        .iter()
        .filter(|e| matches!(e, Event::RealmBoundary { .. }))
        .collect();

    // Expected boundary pairs (in DFS order):
    // 1. export enter, 2. import enter, 3. import leave,
    // 4. import enter, 5. import leave, 6. export leave.
    let expected: Vec<Event> = vec![
        Event::RealmBoundary {
            direction: 0,
            fn_kind: 1,
            fn_index: 0,
        }, // export enter "run"
        Event::RealmBoundary {
            direction: 0,
            fn_kind: 0,
            fn_index: 0,
        }, // import enter $cb
        Event::RealmBoundary {
            direction: 1,
            fn_kind: 0,
            fn_index: 0,
        }, // import leave $cb
        Event::RealmBoundary {
            direction: 0,
            fn_kind: 0,
            fn_index: 0,
        }, // second $cb enter
        Event::RealmBoundary {
            direction: 1,
            fn_kind: 0,
            fn_index: 0,
        }, // second $cb leave
        Event::RealmBoundary {
            direction: 1,
            fn_kind: 1,
            fn_index: 0,
        }, // export leave "run"
    ];
    let actual: Vec<Event> = boundaries.into_iter().cloned().collect();
    assert_eq!(actual, expected, "realm-crossing event sequence mismatch");
}

#[test]
fn test_wasm_recorder_runtime_realm_boundary_carries_correlation_token() {
    // We can't observe the *runtime* value of the correlation
    // token from a static IR walk, but we *can* assert the
    // instrumented module declares the
    // `__ct_correlation_token() -> i64` import and calls it
    // exactly once per `__ct_emit_realm_boundary` invocation
    // (i.e. the bridge between M27 and M25 is structurally
    // present).
    let wat = r#"
        (module
          (import "env" "callback" (func $cb (param i32)))
          (func (export "run") (param $arg i32)
            local.get $arg
            call $cb))
    "#;
    let instrumented = instrument_wat(wat);
    let module = walrus::Module::from_buffer(&instrumented).expect("re-parse");

    let token_id = module
        .imports
        .iter()
        .find(|i| i.name == codetracer_wasm_instrumenter::hooks::HOOK_CORRELATION_TOKEN)
        .and_then(|i| match i.kind {
            walrus::ImportKind::Function(f) => Some(f),
            _ => None,
        })
        .expect("correlation token import must be declared");
    let realm_id = module
        .imports
        .iter()
        .find(|i| i.name == codetracer_wasm_instrumenter::hooks::HOOK_REALM_BOUNDARY)
        .and_then(|i| match i.kind {
            walrus::ImportKind::Function(f) => Some(f),
            _ => None,
        })
        .expect("realm boundary import must be declared");

    let mut token_calls = 0u32;
    let mut realm_calls = 0u32;
    for (_, lf) in module.funcs.iter_local() {
        let entry = lf.entry_block();
        // Walk all blocks (entry plus nested) so the boundary
        // hooks emitted inside nested control flow also count.
        let mut stack = vec![entry];
        while let Some(id) = stack.pop() {
            for (instr, _) in &lf.block(id).instrs {
                use walrus::ir::Instr;
                match instr {
                    Instr::Call(walrus::ir::Call { func }) => {
                        if *func == token_id {
                            token_calls += 1;
                        }
                        if *func == realm_id {
                            realm_calls += 1;
                        }
                    }
                    Instr::Block(walrus::ir::Block { seq })
                    | Instr::Loop(walrus::ir::Loop { seq }) => stack.push(*seq),
                    Instr::IfElse(walrus::ir::IfElse {
                        consequent,
                        alternative,
                    }) => {
                        stack.push(*consequent);
                        stack.push(*alternative);
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(realm_calls > 0, "no realm-boundary calls were inserted");
    assert_eq!(
        token_calls, realm_calls,
        "every __ct_emit_realm_boundary must be preceded by a fresh \
         __ct_correlation_token() (M25 bridge); saw {token_calls} tokens \
         for {realm_calls} boundary calls",
    );
}

// ---------------------------------------------------------------------------
// Shared memory and atomics: refused, not recorded (spec § 8)
// ---------------------------------------------------------------------------
//
// A module that uses the threads proposal cannot be recorded at its
// boundary: how its threads interleave never crosses one, so no
// boundary log can make a replay reproduce it. Instrumenting such a
// module used to succeed, which moved the failure to replay: long
// after the browser session was recorded, and worded as the replaying
// engine's complaint rather than as the construct and the rule.

/// Instrument `wat` under `config`, insist that the run is refused, and
/// return the whole diagnostic (`{:#}` keeps every context layer).
fn refusal(label: &str, wat: &str, config: PipelineConfig) -> String {
    let original = wat::parse_str(wat).unwrap_or_else(|e| panic!("{label}: bad wat: {e}"));
    match Pipeline::with_config(config).run_bytes(&original) {
        Ok(_) => panic!("{label}: must be refused, not instrumented"),
        Err(err) => format!("{err:#}"),
    }
}

#[test]
fn test_shared_memory_and_atomics_are_refused_with_a_diagnostic() {
    let wat = r#"
        (module
          (memory 1 1 shared)
          (func (export "f") (result i32)
            i32.const 0
            i32.const 1
            i32.atomic.rmw.add))
    "#;
    let text = refusal(
        "shared memory and i32.atomic.rmw.add",
        wat,
        PipelineConfig::default(),
    );
    assert!(
        text.contains("shared memory") && text.contains("atomics"),
        "the diagnostic must name shared memory / atomics: {text}"
    );
    assert!(
        text.contains("§ 8"),
        "the diagnostic must name the rule, § 8: {text}"
    );

    // Control: the same module without `shared`, its atomic
    // read-modify-write spelled as a plain load / add / store, still
    // instruments. Using memory is not what is refused.
    let control = r#"
        (module
          (memory 1 1)
          (func (export "f") (result i32)
            (local $old i32)
            i32.const 0
            i32.const 0
            i32.load
            local.tee $old
            i32.const 1
            i32.add
            i32.store
            local.get $old))
    "#;
    let instrumented = instrument_wat(control);
    walrus::Module::from_buffer(&instrumented)
        .expect("the control must instrument to a valid module");
}

/// Each construct on its own is refused, by name, wherever it sits.
///
/// Every case is a module whose only defect is one construct, beside a
/// healthy export, so a check that looked only at exported functions,
/// only at the top level of a body, or only at `shared` would let one
/// through. The atomic instructions address a memory that is *not*
/// shared: an engine that does not run threads refuses an atomic
/// instruction whatever memory it names, so `shared` cannot be the only
/// trigger.
#[test]
fn test_each_shared_memory_or_atomic_construct_is_refused_by_name() {
    // (label, module, what the diagnostic must name)
    let cases: [(&str, &str, &[&str]); 13] = [
        (
            "a defined shared memory that nothing accesses atomically",
            r#"(module
                 (memory $heap 1 1 shared)
                 (func (export "good") (param i32) (result i32) local.get 0))"#,
            &["memory 0", "`heap`", "shared"],
        ),
        (
            "an imported shared memory",
            r#"(module
                 (import "env" "memory" (memory 1 1 shared))
                 (func (export "good") (param i32) (result i32) local.get 0))"#,
            &["memory 0", "`env.memory`", "shared"],
        ),
        (
            "an atomic read-modify-write in an export",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad") (result i32)
                   i32.const 0
                   i32.const 1
                   i32.atomic.rmw.add))"#,
            &["`bad`", "`i32.atomic.rmw.add`"],
        ),
        (
            "a narrow atomic exchange in a function nothing exports or calls",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (result i64)
                   i32.const 0
                   i64.const 1
                   i64.atomic.rmw8.xchg_u))"#,
            &["`bad`", "`i64.atomic.rmw8.xchg_u`"],
        ),
        (
            "an atomic read-modify-write in a function with no name",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func (result i32)
                   i32.const 0
                   i32.const 1
                   i32.atomic.rmw.sub))"#,
            &["function 1", "`i32.atomic.rmw.sub`"],
        ),
        (
            "a narrow compare-exchange inside a block",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad") (result i32)
                   (block (result i32)
                     i32.const 0
                     i32.const 0
                     i32.const 1
                     i32.atomic.rmw16.cmpxchg_u)))"#,
            &["`bad`", "`i32.atomic.rmw16.cmpxchg_u`"],
        ),
        (
            "a narrow atomic load inside a loop",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad") (result i64)
                   (loop (result i64)
                     i32.const 0
                     i64.atomic.load32_u)))"#,
            &["`bad`", "`i64.atomic.load32_u`"],
        ),
        (
            "an atomic load",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad") (result i32)
                   i32.const 0
                   i32.atomic.load))"#,
            &["`bad`", "`i32.atomic.load`"],
        ),
        (
            "a narrow atomic store in an else arm",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad") (param i32)
                   (if (local.get 0)
                     (then nop)
                     (else
                       i32.const 0
                       i32.const 1
                       i32.atomic.store8))))"#,
            &["`bad`", "`i32.atomic.store8`"],
        ),
        (
            "an atomic store",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad")
                   i32.const 0
                   i64.const 1
                   i64.atomic.store))"#,
            &["`bad`", "`i64.atomic.store`"],
        ),
        (
            "a 32-bit wait inside a try_table body",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad") (result i32)
                   (block $h
                     (try_table (catch_all $h)
                       i32.const 0
                       i32.const 0
                       i64.const 0
                       memory.atomic.wait32
                       drop))
                   i32.const 0))"#,
            &["`bad`", "`memory.atomic.wait32`"],
        ),
        (
            "a 64-bit wait and a notify",
            r#"(module
                 (memory 1 1)
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad") (result i32)
                   i32.const 0
                   i64.const 0
                   i64.const 0
                   memory.atomic.wait64
                   drop
                   i32.const 0
                   i32.const 1
                   memory.atomic.notify))"#,
            &["`bad`", "`memory.atomic.wait64`"],
        ),
        (
            "a fence, which names no memory at all",
            r#"(module
                 (func (export "good") (param i32) (result i32) local.get 0)
                 (func $bad (export "bad")
                   atomic.fence))"#,
            &["`bad`", "`atomic.fence`"],
        ),
    ];

    for (label, wat, names) in cases {
        let text = refusal(label, wat, PipelineConfig::default());
        for name in names {
            assert!(
                text.contains(name),
                "{label}: the diagnostic must name {name}: {text}"
            );
        }
        assert!(
            text.contains("§ 8"),
            "{label}: the diagnostic must name the rule, § 8: {text}"
        );
    }
}

/// …and under every configuration.
///
/// The reference-typed boundary refusal depends on value capture,
/// because only value capture would leave the hole. Nothing a
/// configuration switches off makes a module that uses threads
/// recordable, so this refusal depends on none. In particular the
/// store pass, which used to instrument an atomic store with a plain,
/// non-atomic pre-read, must not get to see one.
#[test]
fn test_shared_memory_and_atomics_are_refused_under_every_config() {
    let modules = [
        (
            "a shared memory",
            r#"(module
                 (memory 1 1 shared)
                 (func (export "f") (param i32) (result i32) local.get 0))"#,
        ),
        (
            "an atomic store",
            r#"(module
                 (memory 1 1)
                 (func (export "f") (param i32)
                   i32.const 0
                   local.get 0
                   i32.atomic.store))"#,
        ),
    ];
    let configs = [
        ("the default config", PipelineConfig::default()),
        (
            "value capture off",
            PipelineConfig {
                capture_boundary_values: false,
                ..PipelineConfig::default()
            },
        ),
        (
            "the store pass on",
            PipelineConfig {
                instrument_stores: true,
                ..PipelineConfig::default()
            },
        ),
        ("every pass off", PipelineConfig::none()),
    ];
    for (module_label, wat) in modules {
        for (config_label, config) in &configs {
            let label = format!("{module_label} under {config_label}");
            let text = refusal(&label, wat, config.clone());
            assert!(
                text.contains("§ 8"),
                "{label}: the diagnostic must name the rule, § 8: {text}"
            );
        }
    }
}
