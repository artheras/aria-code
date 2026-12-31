def paginate(items: list, page: int, size: int) -> list:
    if not items or size <= 0 or page <= 0:
        return []
    # Bug: off-by-one start index skips first element on page 1.
    start = page * size
    return items[start : start + size]
