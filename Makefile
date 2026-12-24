# One command surface for contributors and CI: `make check` is the full merge gate.
CARGO ?= cargo

# A bare `make` installs the app and the CLI for the current user.
.DEFAULT_GOAL := install
export PREFIX DESTDIR DEMO_DRY_RUN

.PHONY: check core-check vendor-check fmt fmt-check lint test pilot-check package package-release clean icons-check windows-check workflows-lint licenses licenses-check readme-images-check container-check install uninstall demo

check: fmt-check lint test core-check vendor-check readme-images-check

fmt:
	$(CARGO) fmt

fmt-check:
	$(CARGO) fmt --check

lint:
	$(CARGO) clippy --all-targets --all-features --locked -- -Dwarnings

# The app's tests must never open a window on the developer's display, so both display
# variables are unset for the test run.
test:
	env -u WAYLAND_DISPLAY -u DISPLAY $(CARGO) test --workspace --locked

# Core must build without the keychain feature, and its public docs must have no broken links.
core-check:
	$(CARGO) check -p apinata-core --no-default-features --locked
	RUSTDOCFLAGS=-Dwarnings $(CARGO) doc --no-deps -p apinata-core --features update --locked

# The vendored regex engine is a workspace of its own, so `test` never reaches its suite.
vendor-check:
	$(CARGO) test --locked --manifest-path vendor/regress/Cargo.toml --features utf16

# The pilot package sits outside the workspace because its host crate is private, so CI never builds it.
PILOT := --manifest-path tools/apinata-pilot/Cargo.toml
pilot-check:
	$(CARGO) fmt --check $(PILOT)
	$(CARGO) clippy $(PILOT) --all-targets --all-features -- -Dwarnings
	env -u WAYLAND_DISPLAY -u DISPLAY $(CARGO) test $(PILOT)

package:
	scripts/package-linux.sh

# PREFIX (default ~/.local) and DESTDIR pass through to the script; see scripts/install.sh.
install:
	bash scripts/install.sh install

uninstall:
	bash scripts/install.sh uninstall

# Opens examples/demo in the app with a throwaway profile; DEMO_DRY_RUN=1 only prints the launch.
demo:
	bash scripts/demo.sh

# Run through bash so Windows never depends on the exec bit or the shebang.
package-release:
	bash scripts/release.sh package

clean:
	$(CARGO) clean

icons-check:
	$(CARGO) xtask icons --check

windows-check:
	$(CARGO) xtask check-windows --require

workflows-lint:
	scripts/actionlint.sh

# Not part of `make check`, which must not need cargo-about; run both before a release.
licenses:
	bash scripts/licenses.sh generate

licenses-check:
	bash scripts/licenses.sh check

# Every local image the README names must exist once assets/screenshots/ does.
readme-images-check:
	bash scripts/readme-images-check.sh

# Builds the static CLI and the container image for this host's arch, then smoke-tests it.
# Outside `make check`: it needs podman (or CONTAINER_TOOL), musl-gcc and cargo-about.
CONTAINER_ARCH := $(shell uname -m)
CONTAINER_OCI := $(if $(filter aarch64,$(CONTAINER_ARCH)),arm64,amd64)
CONTAINER_TARGET := $(or $(CARGO_TARGET_DIR),target)
container-check:
	CC_$(CONTAINER_ARCH)_unknown_linux_musl=musl-gcc $(CARGO) build --release --locked -p apinata-cli --target $(CONTAINER_ARCH)-unknown-linux-musl
	bash scripts/container.sh context $(CONTAINER_TARGET)/container-context $(CONTAINER_ARCH)=$(CONTAINER_TARGET)/$(CONTAINER_ARCH)-unknown-linux-musl/release/apinata
	bash scripts/container.sh build localhost/apinata:check $(CONTAINER_TARGET)/container-context
	bash scripts/container.sh smoke localhost/apinata:check-$(CONTAINER_OCI)
