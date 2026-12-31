def clip_utf8(text: str, max_bytes: int) -> str:
    # Bug: raw byte slice splits multi-byte UTF-8 characters and raises UnicodeDecodeError.
    return text.encode("utf-8")[:max_bytes].decode("utf-8")
