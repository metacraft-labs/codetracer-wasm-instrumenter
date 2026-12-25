default:
    @just --list

alias t := test
alias fmt := format

# --- Build ------------------------------------------------------------

# Build every workspace member (library, stub host, host-module framework
# and the `ct-instrument` CLI) through the build graph in `repro.nim`:
# `repro build` builds its `default` collection, the same release cargo
# build `build-rust` runs. Without `repro` on PATH the recipe stops and
# says so; `just build-rust` still runs cargo directly.
build:
    @command -v repro >/dev/null 2>&1 || { echo "just build: 'repro' is not on PATH. This recipe runs the build graph in repro.nim; enter this repository's dev shell (nix develop) or install reprobuild. 'just build-rust' runs the cargo build directly." >&2; exit 127; }
    repro build

# Release build of the whole cargo workspace.  `--locked` because
# `Cargo.lock` is committed: the build must fail rather than silently
# re-resolve if a member's manifest drifts from the pinned resolution.
#
# Kept for running cargo directly (for example without repro), but RETIRED
# from CI: `build` runs the same cargo build as the graph's `default`
# collection (repro.nim), and CI runs `repro build`. A second CI step
# running this recipe would run the same cargo command twice.
build-rust:
    cargo build --workspace --release --locked

# Cross-check that the dev shell really carries the `wasm32-unknown-unknown`
# rust-std the instrumentation pipeline's consumers compile guest code with.
build-wasm-target-check:
    rustc --print target-libdir --target wasm32-unknown-unknown

# --- Test -------------------------------------------------------------

# Run the full test suite through the build graph in `repro.nim`:
# `repro test` runs its `test` collection, the workspace cargo tests and the
# golden-fixture build they depend on, as `test-rust` does. The plugin and
# runtime suites stay out of it, as they stay out of this recipe. Without
# `repro` on PATH the recipe stops and says so; `just test-rust` still runs
# them directly.
test:
    @command -v repro >/dev/null 2>&1 || { echo "just test: 'repro' is not on PATH. This recipe runs the build graph in repro.nim; enter this repository's dev shell (nix develop) or install reprobuild. 'just test-rust' runs the tests directly." >&2; exit 127; }
    repro test

# Build the golden wasm fixtures with the producer's pinned compiler and
# content-stamped fixture builder. The recorder removed committed wasm
# binaries; consumers use its build output.
test-golden-fixtures:
    repro exec ../codetracer-wasm-recorder -- sh -c 'cd ../codetracer-wasm-recorder && go test ./cmd/wazero -run "^TestRecorderGoldenFixturesBuild$" -count=1'

# Whole-workspace cargo test run (unit tests + the `verification`,
# `parity`, `cli_smoke`, `boundary_values`, `boundary_decode`,
# `exception_handling`, `factory_logs_all_calls` and `stylus_parity`
# integration suites), after the golden fixtures are built.
#
# `exception_handling` executes its modules under the host V8 through
# `node`, because `wasmi` cannot enable the exceptions proposal. `node`
# comes from this repo's own flake, so the suite is self-contained from
# inside the dev shell.
#
# Kept for running the tests directly, but RETIRED from CI for the same
# reason as `build-rust`: `test` runs the same workspace cargo tests and
# golden-fixture build as the graph's `test` collection, and CI runs
# `repro test`. CI therefore no longer runs plain cargo outside the build
# graph, so a divergence between this recipe and the graph is not caught
# by CI; run this recipe by hand after changing either.
test-rust: test-golden-fixtures
    cargo test --workspace --locked

# The bundler plugin wrappers under `plugins/` are plain ESM modules
# tested with node's built-in runner.  They are not part of `test`
# because they only shell out to the CLI built by `build-rust`.
test-plugins:
    for p in plugins/*/; do (cd "$p" && node --test index.test.js); done

# The browser-side runtime shims under `recorder-runtime/` are plain ESM
# modules, likewise tested with node's built-in runner.  Kept out of
# `test` for the same reason as `test-plugins`: `test` runs only the
# cargo suite that `test-rust` runs.
test-runtime:
    cd recorder-runtime && node --test host_runtime.test.js browser_session.test.js host_state.test.js

# --- Lint -------------------------------------------------------------

lint: lint-rust lint-nix

lint-rust:
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo fmt --all -- --check

lint-nix:
    nixfmt --check flake.nix

# --- Format -----------------------------------------------------------

format: format-rust format-nix

format-rust:
    cargo fmt --all

format-nix:
    nixfmt flake.nix

# --- Nix --------------------------------------------------------------

# Verify the flake's default package builds.
nix-build:
    nix build .#default

# Entering the dev shell from another git repository must write nothing there.
# Runs `nix develop`, so it is not part of the in-shell test recipes.
test-dev-shell:
    bash tests/test_dev_shell_writes_nothing_elsewhere.sh
