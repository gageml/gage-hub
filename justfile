set positional-arguments := true

# A build made here reports a dev version: the version in Cargo.toml,
# then +dev. and the commit. A build of changes that are not committed
# ends in .dirty.

export GAGE_DEV_VERSION := `printf '%s+dev.%s%s' "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)" "$(git rev-parse --short=7 HEAD)" "$(git diff --quiet HEAD -- || echo .dirty)"`

# Show this help and exit
help:
    @just -l --unsorted

# Build for debug
build:
    cargo build --locked --workspace

# Run gage
run *args:
    @cargo build --quiet --locked --profile local -p gage-cli
    @target/local/gage "$@"

# Build for release
build-release:
    cargo build --locked --release -p gage-cli

# Built with the local profile (see Cargo.toml), which builds in a few
# seconds after a change. It is not what is distributed.
#

# Install gage to ~/.local/bin
install-bin:
    cargo build --locked --profile local -p gage-cli
    install -Dm755 -t "$HOME/.local/bin" target/local/gage

# Install a release version to ~/.local/bin
install-rel: build-release
    install -Dm755 -t "$HOME/.local/bin" target/release/gage

# The docs are the Markdown files in docs, shown with Rspress. A page
# that is open reloads when its file is saved. Needs Node and pnpm.
#

# Serve the docs, and update them on each change
docs port="3003":
    pnpm install --frozen-lockfile && pnpm dev --port {{ port }} --host 127.0.0.1

# The program is built again only when its source is newer than it, so
# that a commit does not wait for cargo.
#

# Check code before commits
hygiene *args:
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{ justfile_directory() }}"
    scan=target/release/gage-hygiene
    newer=$(find gage-hygiene Cargo.toml Cargo.lock -newer "$scan" -print -quit 2>&1 || true)
    if [ ! -x "$scan" ] || [ -n "$newer" ]; then
        cargo build --quiet --locked --release -p gage-hygiene
        touch "$scan"
    fi
    exec "$scan" "$@"

# Tags current main as v<version> and pushes the tag, which starts
# release.yml: it builds every platform and publishes the release when
# every build succeeds. The version must be the one in Cargo.toml of
# main, with or without a leading v: it is given to show that a release
# is meant. Refuses when that version is already tagged.
#

# Release Gage
release version="":
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{ justfile_directory() }}"
    # Not --tags: the pre tag moves, and git refuses to move it
    git fetch --quiet origin main
    version=$(git show origin/main:Cargo.toml | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1)
    if [ -z "$version" ]; then
        echo "no version in Cargo.toml of main" >&2
        exit 1
    fi
    if [ -z "${1:-}" ]; then
        echo "this publishes a release of main. To release $version: just release $version" >&2
        exit 1
    fi
    if [ "${1#v}" != "$version" ]; then
        echo "main is at version $version, not ${1#v}: nothing was released" >&2
        exit 1
    fi
    tag="v$version"
    if [ -n "$(git ls-remote --tags origin "refs/tags/$tag")" ]; then
        echo "$tag is already released: raise the version first" >&2
        exit 1
    fi
    git tag "$tag" origin/main
    git push origin "$tag"
    echo "Released $tag at $(git rev-parse --short origin/main)"
    echo "Next: raise the version to the one after it"

# Starts release.yml on main, which builds every platform and publishes
# the pre-release build. The version must be the one in Cargo.toml of
# main, with or without a leading v: it is given to show that a
# pre-release is meant.
#

# Release Gage as pre-release version
pre-release version="":
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{ justfile_directory() }}"
    git fetch --quiet origin main
    version=$(git show origin/main:Cargo.toml | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1)
    if [ -z "$version" ]; then
        echo "no version in Cargo.toml of main" >&2
        exit 1
    fi
    if [ -z "${1:-}" ]; then
        echo "this publishes a pre-release build of main. To publish $version: just pre-release $version" >&2
        exit 1
    fi
    if [ "${1#v}" != "$version" ]; then
        echo "main is at version $version, not ${1#v}: nothing was published" >&2
        exit 1
    fi
    gh workflow run release.yml --ref main
