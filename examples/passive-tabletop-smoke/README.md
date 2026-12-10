# Optional passive MuJoCo tabletop smoke

This standalone example tests that a ball falling under gravity contacts a fixed
tabletop and settles. It uses no actuators, sensors, controller, rendering,
hardware link, or live inputs. It does not change Aria's runtime dependencies
and is not run automatically by CI.

From the repository root, with Python 3.12 on macOS or Linux:

```sh
python3.12 -m venv /tmp/aria-mujoco-smoke
/tmp/aria-mujoco-smoke/bin/python -m pip install 'mujoco==3.17.0'
/tmp/aria-mujoco-smoke/bin/python examples/passive-tabletop-smoke/smoke.py > replay.json
```

Installing the package needs package-index access; running the script itself is
offline and headless. The script advances two independent instances of the
same scene for 1,000 steps each, checks contact and settling, and compares the
traces. JSON stdout includes the engine version, scene digest, first contact,
and a sampled trace. No captures are checked in.

On Linux x86-64 with Python 3.12.16 and MuJoCo 3.17.0, first contact occurred
at 0.228 s and the ball's center settled at about 0.04963 m at 2.0 s. Two
separate invocations also produced identical JSON on that machine. Bit-for-bit
equality across different platforms or MuJoCo versions is not claimed.

This is distinct from Aria's [static observation replay](../../docs/static-observation-replay.md),
which does not use a physics engine.

Verify a saved receipt against a fresh offline replay of the checked-in scene:

```sh
/tmp/aria-mujoco-smoke/bin/python examples/passive-tabletop-smoke/smoke.py --verify replay.json
```

The engine version, scene SHA-256, step and event times, contact counts,
sample layout, and simulation-only metadata must match exactly. Sampled height
and vertical speed have absolute tolerances of 1 µm and 10 µm/s, respectively.
A mismatch exits nonzero and names the failing field, without printing a
success result. This checks agreement with the local rerun, not who generated
the receipt, or whether it describes any real equipment.

Compare timestep sensitivity for this fixed scene:

```sh
/tmp/aria-mujoco-smoke/bin/python examples/passive-tabletop-smoke/smoke.py --compare-timesteps
```

This runs the scene at 2 ms and 1 ms for the same simulated 2 s, sampling
positions at common 100 ms intervals. It reports first contact and final
settling measurements, including the largest height difference at the sampled
times. Contact is observed at discrete step boundaries. The comparison uses
post-step positions and contacts aligned to the timestamp; the original v1
receipt and `--verify` keep their existing observation convention.

This is a two-point sensitivity comparison, not proof of numerical convergence
or validation against a real experiment. No real equipment is involved.

For a numerical regression check, supply an explicit budget. The same command
can serve as an opt-in job in your own test pipeline after installing the
pinned MuJoCo version in the optional environment above:

```sh
set -eu
/tmp/aria-mujoco-smoke/bin/python examples/passive-tabletop-smoke/smoke.py \
  --compare-timesteps --max-height-difference-m 0.001 > tabletop-regression.json
```

The job can archive `tabletop-regression.json` even when the command exits 3.
Exit 0 means the reported maximum sampled height difference met the inclusive
budget; exit 3 means it exceeded the budget. Both write the simulation report,
with a `regression_gate` object containing the input budget, reported
observation, and `within_budget` Boolean. Exit 1 indicates a simulation or
environment error and exit 2 indicates invalid arguments; neither writes a
report. Run without the budget option to get the unchanged observational report.
This adds no MuJoCo installation or workload to Aria Code's regular CI.

The 1 mm budget above is an example, not a default or recommended physical
tolerance. It applies only to the sampled discrepancy for this fixed,
simulation-only example, not to physical accuracy, numerical convergence,
safety, or worst-case differences between sample times.
