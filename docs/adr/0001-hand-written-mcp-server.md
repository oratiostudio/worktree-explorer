# ADR 0001: hand-written MCP server over stdio

Status: accepted

## Context
The MCP server (`worktree-explorer-cli mcp`) needs four methods: `initialize`, `ping`, `tools/list`, `tools/call`. It guards a tool that can delete work, so every dependency widens the review surface.

## Decision
Implement the JSON-RPC loop by hand in `crates/worktree-cli/src/mcp.rs` (newline-delimited JSON, stdio only, no sockets). It adds no dependencies beyond `serde_json`, which the CLI already used.

## Consequences
- Small and fully covered by integration tests that drive the real binary.
- We support only tools: no resources, prompts, sampling or batching, and no streaming. Clients that need those cannot use this server.
- Protocol revisions are our job. We echo a supported client version (2025-06-18, 2025-03-26, 2024-11-05) and otherwise answer with the newest.
- Revisit if the protocol surface we need grows (for example, approval via elicitation), at which point a maintained crate may be cheaper than owning the protocol.
