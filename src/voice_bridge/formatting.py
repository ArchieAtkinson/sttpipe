from __future__ import annotations

TAGS = ("prose", "comment", "thought")


def format_block(text: str, tag: str) -> str:
    if tag not in TAGS:
        raise ValueError(f"unknown tag: {tag!r}")
    body = text.strip()
    if not body:
        return ""
    if tag == "prose":
        return body
    if tag == "thought":
        return "*" + body.replace("*", "\\*") + "*"
    return "<!-- " + body.replace("--", "- -") + " -->"


def format_chunk(text: str, tag: str, paragraph_end: bool = False) -> str:
    block = format_block(text, tag)
    if not block:
        return ""
    return block + ("\n\n" if paragraph_end else " ")
