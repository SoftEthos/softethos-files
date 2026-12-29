"""Exercise HEIC previews with disposable synthetic photos.

After building the Linux desktop, run in a Python test environment with Pillow
and pillow-heif (tested with 13.0.0 and 1.9.0 respectively). The application
itself does not require either Python package.

    python3 tests/heic.py target/release/notes-desktop
    python3 tests/heic.py /path/to/softethos-files-portable
"""

import io
import os
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from time import monotonic

import pillow_heif as heif
from PIL import Image, ImageStat

DEST: Path
MIB = 1024 * 1024
VALID = {
    "tiny": (48, 32),
    "physical": (32, 48),
    "irot": (32, 48),
    "ten-bit": (48, 32),
    "multiple": (48, 32),
    "camera": (3024, 4032),
    "odd": (3001, 1501),
    "wide": (16384, 64),
    "twentyfour": (6000, 4000),
    "edge": (8000, 4000),
}
PORTRAIT = {"irot", "irot-only", "physical", "camera"}


def check(ok, message):
    if not ok:
        raise AssertionError(message)


def sample(name):
    return (DEST / (name + ".heic")).read_bytes()


def padded(size):
    tiny = sample("tiny")
    free_size = size - len(tiny)
    return tiny + free_size.to_bytes(4, "big") + b"free" + bytes(free_size - 8)


def cases():
    for name, wh in VALID.items():
        yield name, sample(name), wh
    tiny = sample("tiny")
    # Keep the heic compatibility brand, using generic HEIF for the major brand.
    yield "generic-heif", tiny[:8] + b"mif1" + tiny[12:], VALID["tiny"]
    # irot must work by itself. Neutralize only the duplicate EXIF orientation.
    rotated = sample("irot")
    exif = Image.Exif()
    exif[274] = 6
    original = exif.tobytes()
    exif[274] = 1
    normalized = rotated.replace(original[6:], exif.tobytes()[6:])
    check(normalized != rotated, "could not normalize EXIF orientation")
    yield "irot-only", normalized, VALID["irot"]
    yield "exactly-16-MiB", padded(16 * MIB), VALID["tiny"]
    yield "oversize-by-1-byte", padded(16 * MIB + 1), None
    yield "oversize-by-pixels", sample("oversize"), None
    yield "oversize-by-width", sample("too-wide"), None
    yield "empty", b"", None
    yield "plain-text", b"ordinary note", None
    yield "truncated-heic", sample("tiny")[:80], None
    png = io.BytesIO()
    Image.new("RGB", (8, 8)).save(png, format="PNG")
    yield "png", png.getvalue(), None


def verify_jpeg(blob, name, size):
    check(0 < len(blob) <= 16 * MIB, f"{len(blob)} bytes outside JPEG budget")
    check(
        blob.startswith(b"\xff\xd8") and blob.endswith(b"\xff\xd9"),
        "expected only JPEG bytes",
    )
    im = Image.open(io.BytesIO(blob))
    check(im.format == "JPEG", f"wrong format {im.format}")
    w, h = im.size
    scale = min(1, 2560 / max(size))
    check(max(im.size) == min(2560, max(size)), f"output {im.size} for {size}")
    check(
        all(abs(a - b * scale) < 1.01 for a, b in zip(im.size, size)),
        f"aspect ratio {im.size} for {size}",
    )
    check(im.getexif().get(274, 1) == 1, "retained orientation would rotate twice")
    im = im.convert("RGB")
    # These reference colors come directly from the generator, before HEIC compression.
    worst = 0
    for x in (1, 3):
        for y in (1, 3):
            red = (y if name in PORTRAIT else x) == 1
            expected = (230, 20, 30) if red else (10, 40, 240)
            actual = im.getpixel((x * w // 4, y * h // 4))
            worst = max(worst, max(abs(a - b) for a, b in zip(actual, expected)))
            check(
                worst <= 20,
                f"wrong color or orientation at {x}/4,{y}/4: {actual} vs {expected}",
            )
    quality = f"max RGB error {worst}/255"
    if name == "camera":
        # A 256-pixel thumbnail cannot resolve this calibration pattern.
        strip = im.crop((w * 15 // 32, 0, w * 17 // 32, h)).convert("L")
        contrast = ImageStat.Stat(strip).stddev[0]
        check(contrast > 55, f"lost detail, strip contrast {contrast:.1f}")
        quality += f", fine pattern contrast {contrast:.1f}/255"
    return f"{w}×{h}, JPEG {len(blob)} bytes, {quality}"


RED = (230, 20, 30)
BLUE = (10, 40, 240)


def stripes(w, h):
    im = Image.new("RGB", (w, h), RED)
    im.paste(BLUE, (w // 2, 0, w, h))
    return im


def save(name, im, **options):
    path = DEST / (name + ".heic")
    heif.encode(im.mode, im.size, im.tobytes(), path, quality=95, **options)
    return path


def inspect(path):
    return heif.open_heif(path.read_bytes())


def small():
    im = stripes(48, 32)
    path = save("tiny", im)
    assert path.stat().st_size <= 1024
    save("physical", im.transpose(Image.Transpose.ROTATE_270))
    exif = Image.Exif()
    exif[274] = 6
    path = save("irot", im, exif=exif.tobytes())
    assert b"irot" in path.read_bytes()
    assert inspect(path).size == (32, 48)
    path = DEST / "ten-bit.heic"
    heif.encode(
        "RGB;16",
        im.size,
        b"".join(bytes((v, v)) for v in im.tobytes()),
        path,
        bit_depth=10,
        quality=95,
    )
    assert inspect(path).info["bit_depth"] == 10
    path = DEST / "multiple.heic"
    frames = heif.from_pillow(Image.new("RGB", (64, 48), (0, 255, 0)))
    frames.add_from_pillow(im)
    frames.save(path, primary_index=1, quality=95, save_all=True)
    f = inspect(path)
    assert len(f) == 2 and f.primary_index == 1


def large():
    from PIL import ImageDraw

    im = stripes(4032, 3024)
    # A narrow high-frequency calibration strip disappears in the thumbnail.
    draw = ImageDraw.Draw(im)
    for x in range(0, im.width, 16):
        draw.rectangle(
            (x, im.height * 7 // 16, x + 7, im.height * 9 // 16), fill=(230, 230, 230)
        )
        draw.rectangle(
            (x + 8, im.height * 7 // 16, x + 15, im.height * 9 // 16), fill=(16, 16, 16)
        )
    exif = Image.Exif()
    exif[274] = 6
    camera = inspect(
        save("camera", im, exif=exif.tobytes(), tile_size=512, thumbnails=[256])
    )
    assert camera.info["thumbnails"] == [256] and camera.info.get("tiling")
    del im, draw
    for name, w, h in [
        ("odd", 3001, 1501),
        ("wide", 16384, 64),
        ("too-wide", 16386, 64),
        ("twentyfour", 6000, 4000),
        ("edge", 8000, 4000),
        ("oversize", 8002, 4000),
    ]:
        save(name, stripes(w, h), tile_size=512)


def run(exe, name, data, size):
    with TemporaryDirectory(dir=DEST) as scratch:
        env = dict(
            os.environ,
            HOME=scratch,
            TMPDIR=scratch,
            XDG_RUNTIME_DIR=scratch,
            XDG_CONFIG_HOME=scratch,
            XDG_CACHE_HOME=scratch,
            XDG_DATA_HOME=scratch,
            SOFTETHOS_FILES_DB=str(Path(scratch) / "unused.sqlite3"),
        )
        proc = subprocess.run(
            [exe, "--heic-preview-worker"],
            check=False,
            input=data,
            capture_output=True,
            cwd=scratch,
            env=env,
            timeout=25,
        )
        check(not list(Path(scratch).rglob("*.sqlite3")), "worker opened a notebook")
    reason = proc.stderr.decode(errors="replace").strip()[:480]
    if size is None:
        check(
            proc.returncode > 0 and not proc.stdout,
            f"expected controlled rejection, exit {proc.returncode} with {len(proc.stdout)} bytes: {reason}",
        )
        return "rejected " + reason[:120]
    check(proc.returncode == 0, f"exit {proc.returncode}: {reason}")
    return verify_jpeg(proc.stdout, name, size)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    exe = Path(sys.argv[1]).resolve(strict=True)
    with TemporaryDirectory(prefix="notes-heic-") as directory:
        DEST = Path(directory)
        small()
        large()
        for number, (name, data, size) in enumerate(cases(), 1):
            start = monotonic()
            detail = run(exe, name, data, size)
            print(f"PASS  {name:<20} {monotonic() - start:.2f}s  {detail}", flush=True)
        print(f"{number} HEIC checks passed")
