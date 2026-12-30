"""Check the public launcher guide for retired implementation-only wording."""
from pathlib import Path

GUIDE = Path(__file__).resolve().parent.parent / "README.md"
RETIRED = (
    "integrated arrows", "untested upstream", "pipeline blobs",
    "pipeline worker stack", "quad-mask", "raw settings",
    "nvngx_dlssd.dll", "old texture-address lookup switch",
    "mip-worker byte budget", "mip workers", "vram",
    "without a pipeline catalog", "technical key", "runtime key",
    "technical name", "larp runtime",
)

def main():
    text = GUIDE.read_text(encoding="utf-8").casefold()
    found = [phrase for phrase in RETIRED if phrase.casefold() in text]
    if found:
        raise SystemExit("Revise player guide wording: " + ", ".join(found))
    print("Player guide wording check passed")

if __name__ == "__main__":
    main()
