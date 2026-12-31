def clearance_gap(a_max: float, b_min: float) -> float | None:
    gap = b_min - a_max
    # Bug: treats touching surface (0.0) as falsy and returns None.
    if not gap:
        return None
    return gap
