#!/bin/bash
# Run after rustup target add --toolchain stable x86_64-pc-windows-gnullvm.
# Usage: bash scripts/build-panereel-macos.sh /absolute/path/to/llvm-mingw
set -euo pipefail
llvm=$(cd "${1:?Pass the LLVM-MinGW installation directory}" && pwd)
cd "$(dirname "$0")/.."
build=${PANEREEL_BUILD_DIR:-"$PWD/target/panereel-mac"}
export PATH="$llvm/bin:$PATH" CARGO_TARGET_DIR="$build/target"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=x86_64-w64-mingw32-clang
target=x86_64-pc-windows-gnullvm
mkdir -p "$build/static"
# rustc switches to -Bdynamic before -lunwind. Search the static archive first.
cp "$llvm/x86_64-w64-mingw32/lib/libunwind.a" "$build/static/"
echo '1 24 "resources/panereel.manifest"' > "$build/panereel.rc"
x86_64-w64-mingw32-windres -I "$PWD" -i "$build/panereel.rc" -O coff -o "$build/manifest.o"
# Unit separators keep paths containing spaces intact.
flags=(-C "link-arg=$build/manifest.o" -C link-arg=-static "-Lnative=$build/static" -Dwarnings)
CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; echo "${flags[*]}")
export CARGO_ENCODED_RUSTFLAGS
cargo +stable build --release --offline --locked --target "$target" --bins -j 4
cd "$CARGO_TARGET_DIR/$target/release"
for exe in panereel.exe panereel-ctl.exe panereel-settings.exe; do
    llvm-objdump -p "$exe" > "$exe.headers"
    if grep -i 'DLL Name: libunwind.dll' "$exe.headers"; then
        echo "Unexpected libunwind.dll dependency in $exe" >&2
        exit 1
    fi
done
echo "Windows x64 executables in $PWD"
