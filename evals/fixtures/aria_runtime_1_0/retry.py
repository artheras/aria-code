def retry_once(fn):
    # Bug: retries ValueError indefinitely instead of stopping after 2 attempts.
    while True:
        try:
            return fn()
        except ValueError:
            continue
