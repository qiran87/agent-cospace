# Development API contract

`agent-cospace-development.json` documents the currently implemented company
HTTP routes and derives JSON schemas from the Rust wire types. It is marked
`x-development-only: true` because the server still advertises protocol `0–0`.

Regenerate after changing a wire type or route:

```sh
cargo run --locked --offline -q -p agent-cospace-server -- print-openapi-dev > openapi/agent-cospace-development.json
cargo test --locked --offline -p agent-cospace-server openapi::tests::committed_document_matches_types_and_router_paths
```

The router inventory and generated artifact are checked by the test. The
document describes implemented paths; it does not certify the remaining PRD
V2 paths, every error status, desktop administration flows, or a released V1
compatibility range. Those gates must pass before publishing a V1 contract.
