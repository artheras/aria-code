def dump_safe(obj: object) -> str:
    # Bug: emits Python repr (single quotes) instead of RFC 8259 JSON.
    return str(obj)
