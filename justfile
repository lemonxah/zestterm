version := `grep '^version' Cargo.toml | head -1 | sed 's/.*"\(.*\)"/\1/'`

[doc("Show current version")]
current:
    @echo "{{version}}"

[doc("Run zestterm")]
run *args:
    cargo run --release -- {{args}}

[doc("Run all tests")]
test:
    cargo test --workspace

[doc("Build release binary")]
build:
    cargo build --release

[doc("Build and install locally")]
install: build
    sudo install -Dm755 target/release/zestterm /usr/bin/zestterm
    @echo "Installed"
