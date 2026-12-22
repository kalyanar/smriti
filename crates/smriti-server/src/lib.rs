//! The pieces of `smriti serve` an add-on host can reuse. `hookcfg` reads the same hook list as `--hooks FILE` / `SMRITI_HOOKS`
//! (docs/HOOKS.md) and builds the hooks for one request; push them into a `Chain` and serve the add-on's operations with
//! `smriti_mcp::handle_hooked_addon` or `Chain::run_op`, so the list applies to them as it does to the built-in tools.
pub mod hookcfg;
