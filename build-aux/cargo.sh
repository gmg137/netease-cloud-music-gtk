#!/bin/sh

export MESON_BUILD_ROOT="$1"
export MESON_SOURCE_ROOT="$2"
export CARGO_TARGET_DIR="$MESON_BUILD_ROOT"/target
export CARGO_HOME=${CARGO_HOME:="$HOME/.cargo"}
# Preserve the cache location even if a caller supplied a relative CARGO_HOME.
case "$CARGO_HOME" in
    /*) ;;
    *) CARGO_HOME="$PWD/$CARGO_HOME" ;;
esac
export OUTPUT="$3"
export BUILDTYPE="$4"
export APP_BIN="$5"

if [ "$BUILDTYPE" = "release" ]
then
    echo "RELEASE MODE"
    (cd "$MESON_SOURCE_ROOT" && \
        cargo build --manifest-path "$MESON_SOURCE_ROOT"/Cargo.toml --release) && \
        cp "$CARGO_TARGET_DIR"/release/"$APP_BIN" "$OUTPUT"
else
    echo "DEBUG MODE"
    (cd "$MESON_SOURCE_ROOT" && \
        cargo build --manifest-path "$MESON_SOURCE_ROOT"/Cargo.toml) && \
        cp "$CARGO_TARGET_DIR"/debug/"$APP_BIN" "$OUTPUT"
fi

