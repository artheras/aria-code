def calculate_total(path: str) -> int:
    with open(path, encoding="utf-8") as fh:
        return sum(int(line.strip()) for line in fh if line.strip())
