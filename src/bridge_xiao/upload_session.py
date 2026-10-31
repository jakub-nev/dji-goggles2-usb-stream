# PlatformIO extra script: `pio run -t uploadsession` writes session.bin (built by
# `cd src && python3 -m tools.make_session`) into the session partition at 0x200000.
Import("env")


def upload_session(target, source, env):
    # Honour --upload-port so esptool can't pick the USB-TTL adapter by mistake.
    port = env.subst("$UPLOAD_PORT")
    # --after no_reset keeps the chip in the bootloader so `pio run -t upload` can follow directly.
    return env.Execute(
        '"$PYTHONEXE" "$UPLOADER" --chip esp32s3 ' + (f'--port "{port}" ' if port else '')
        + '--after no_reset write_flash 0x200000 "$PROJECT_DIR/session.bin"')


env.AddCustomTarget(
    name="uploadsession",
    dependencies=None,
    actions=[upload_session],
    title="Upload session",
    description="Write session.bin (from src/tools/make_session.py) to the session partition",
)
