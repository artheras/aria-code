# Static bench observation replay

Run the built executable:

```sh
aria-physical replay-static
# The native CLI exposes the same command:
aria-native physical replay-static
```

This command prints one deterministic JSON report for a fixed, synthetic bench
scene. It reads no live input and sends no instructions. The example compares
simulated capture timestamps with the corresponding simulated replay clock:

| Case | Age | Reason |
| --- | --- | --- |
| Fresh | 60 ms | Within the fixture limit |
| At limit | 100 ms | Within the fixture limit; the bound is inclusive |
| Stale | 125 ms | Older than the fixture limit |
| Clock mismatch | Not calculated | Observation is later than the replay clock |

The 100 ms limit belongs to the fixture only. The report does not establish
real sensor or hardware behavior. This is a timestamp replay, not a MuJoCo
run, physical simulation, controller, or actuation check.

For a separate, optional offline physics-engine check, see the
[passive MuJoCo tabletop smoke](../examples/passive-tabletop-smoke/README.md).
It does not change what this static timestamp replay verifies.
