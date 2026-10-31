# PlatformIO extra script: `pio run -t uploadclip` writes clip.bin into the clip partition.
Import("env")


def upload_clip(target, source, env):
    # Honour --upload-port so esptool can't pick the USB-TTL adapter by mistake.
    port = env.subst("$UPLOAD_PORT")
    # --after no_reset keeps the chip in the bootloader so `pio run -t upload` can follow directly.
    return env.Execute(
        '"$PYTHONEXE" "$UPLOADER" --chip esp32s3 ' + (f'--port "{port}" ' if port else '')
        + '--after no_reset write_flash 0x200000 "$PROJECT_DIR/clip.bin"')


env.AddCustomTarget(
    name="uploadclip",
    dependencies=None,
    actions=[upload_clip],
    title="Upload clip",
    description="Write clip.bin (from work/scripts/make_clip.py) to the clip partition",
)
