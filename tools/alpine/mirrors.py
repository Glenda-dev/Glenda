"""Select an Alpine v3.25 transport without changing the trusted release."""
import os
import sys

VARIABLE = "GLENDA_ALPINE_MIRROR"
PREFIX = "https://dl-cdn.alpinelinux.org/alpine/v3.25/"
MIRRORS = {
    "official": PREFIX,
    "tuna": "https://mirrors.tuna.tsinghua.edu.cn/alpine/v3.25/",
    "ustc": "https://mirrors.ustc.edu.cn/alpine/v3.25/",
    "nju": "https://mirrors.nju.edu.cn/alpine/v3.25/",
}


def selected(name=None):
    if name is None:
        name = os.environ.get(VARIABLE, "official")
    if name not in MIRRORS:
        raise ValueError(f"{VARIABLE} must be one of {', '.join(MIRRORS)}")
    return name


def download_url(official_url):
    """Map only the Alpine download tree. Never rewrite release-key URLs."""
    if not official_url.startswith(PREFIX):
        raise ValueError("expected the official Alpine v3.25 download URL")
    name = selected()
    if name != "official":
        print(f"Alpine download mirror {name} ({MIRRORS[name]})", file=sys.stderr)
    return MIRRORS[name] + official_url[len(PREFIX):]


def guest_repository(name=None):
    # Keep the original upstream URL for existing app logs and replays.
    name = selected(name)
    if name == "official":
        return "https://cdn.alpinelinux.org/v3.25/main"
    return MIRRORS[name] + "main"
