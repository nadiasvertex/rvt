---
title: Crates are published to crates.io under the nsx- prefix because the plain names are taken
author: Christopher
date: 2026-12-05
branch: main
id: l-7eec67f0
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/build.yml"
  - Cargo.lock
  - Cargo.toml
  - crates/ctx-core/Cargo.toml
  - crates/ctx/Cargo.toml
  - crates/forge/Cargo.toml
  - crates/rvt/Cargo.toml
  - crates/view/Cargo.toml
---

## Decided
The five workspace packages are named nsx-rvt, nsx-ctx, nsx-ctx-core, nsx-forge and nsx-view for crates.io. The plain names rvt, ctx, ctx-core, forge and view all belong to unrelated crates. nsx- was chosen because neither the bare name nsx nor any nsx-* crate existed. The installed commands stay rvt and ctx, and code still uses forge::, view:: and ctx_core::, through [[bin]] and [lib] name overrides and package = renames in the workspace dependencies.

## Tried and ruled out
- nvx-: the bare nvx crate is an active Microsoft project, so nvx-* would look affiliated.
- cnx-: owned by an X11 status bar that also publishes cnx-contrib.
- cn-: crowded (cn-font-split and others) and read as China or cloud native.
- cx-: free but generic; nsx- was preferred.

## Watch out
- The workspace dependency entries carry version = "0.9.0" next to the path. Bump them together with workspace.package.version at each release, or cargo publish fails.
- cargo --exclude and -p take the package name (nsx-ctx), not the binary name.

In the code: Cargo.toml [workspace.dependencies], crates/*/Cargo.toml, .github/workflows/build.yml
