# Build optimized rvt and ctx binaries.
build:
    cargo build --release

# Run the test suite.
test: check-core
    cargo test

# Fail when ctx-core depends on a UI crate, which belongs in a ctx front end.
check-core:
    #!/usr/bin/env bash
    set -euo pipefail
    found=$(cargo tree -p nsx-ctx-core -e normal --prefix none | grep -E '^(ratatui|crossterm|nsx-view|gpui|gpui-kit|gpui-component) ' | sort -u || true)
    if [ -n "$found" ]; then
      echo "ctx-core must not depend on UI crates, but depends on:" >&2
      echo "$found" >&2
      exit 1
    fi

# Build rvt and ctx and copy them to ~/bin.
install: build
    cargo install --path ./crates/rvt
    cargo install --path ./crates/ctx

# Raise the workspace version in Cargo.toml by "major", "minor" or "patch".
bump-version part:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{ part }}" in
      major|minor|patch) ;;
      *) echo "part must be major, minor, or patch (got '{{ part }}')" >&2; exit 1 ;;
    esac
    current=$(sed -nE '/^\[workspace\.package\]/,/^\[/ s/^version = "([0-9]+\.[0-9]+\.[0-9]+)"/\1/p' Cargo.toml)
    if [ -z "$current" ]; then
      echo "Cargo.toml has no 'version = \"X.Y.Z\"' line under [workspace.package]" >&2
      exit 1
    fi
    IFS=. read -r major minor patch <<< "$current"
    case "{{ part }}" in
      major) major=$((major + 1)); minor=0; patch=0 ;;
      minor) minor=$((minor + 1)); patch=0 ;;
      patch) patch=$((patch + 1)) ;;
    esac
    next="$major.$minor.$patch"
    sed -E -i.bak "/^\[workspace\.package\]/,/^\[/ s/^version = \"[0-9.]+\"/version = \"$next\"/" Cargo.toml
    sed -E -i.bak "s|(path = \"crates/[^\"]+\", version = )\"$current\"|\1\"$next\"|" Cargo.toml
    rm Cargo.toml.bak
    cargo update --workspace --offline --quiet
    echo "$current -> $next"

# Tag HEAD as v<version> from Cargo.toml and push the tag.
release:
    #!/usr/bin/env bash
    set -euo pipefail
    version=$(sed -nE '/^\[workspace\.package\]/,/^\[/ s/^version = "([0-9]+\.[0-9]+\.[0-9]+)"/\1/p' Cargo.toml)
    if [ -z "$version" ]; then
      echo "Cargo.toml has no 'version = \"X.Y.Z\"' line under [workspace.package]" >&2
      exit 1
    fi
    tag="v$version"
    if git rev-parse -q --verify "refs/tags/$tag" >/dev/null \
       || git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null 2>&1; then
      echo "Tag $tag already exists. Run 'just bump-version <major|minor|patch>' and commit the change first." >&2
      exit 1
    fi
    if ! git diff --quiet HEAD -- Cargo.toml Cargo.lock; then
      echo "Cargo.toml or Cargo.lock has uncommitted changes. Commit the version bump before releasing." >&2
      exit 1
    fi
    git tag -a "$tag" -m "rvt $tag"
    git push origin "$tag"
    echo "Pushed $tag"
