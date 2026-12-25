# Run recipes inside the devshell: `nix develop -c just <recipe>`.

default:
    @just --list

# Unit tests
test:
    cargo test

# Lints and formatting
check:
    cargo clippy --all-targets -- -D warnings
    cargo fmt --check
    alejandra --check .

# A VM test on x86_64 Linux: machines, cost or back
vm name *args:
    nix build --no-link -L {{args}} .#checks.x86_64-linux.{{name}}
