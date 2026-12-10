"""Optional headless MuJoCo check for a passive tabletop scene."""
import argparse
import hashlib
import json
import math
from pathlib import Path

SCENE = Path(__file__).with_name("bench.xml")
STEPS = 1000
SAMPLE_EVERY = 50
MAX_RECEIPT_BYTES = 64 * 1024
TOLERANCES = {"center_height_m": 1e-6, "vertical_speed_m_s": 1e-5}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def replay(mujoco, scene_bytes, *, refinement=1, observe_current_position=False):
    model = mujoco.MjModel.from_xml_string(scene_bytes.decode("utf-8"))
    require(model.nu == 0 and model.nsensor == 0, "scene is not passive")
    model.opt.timestep /= refinement
    data = mujoco.MjData(model)
    mujoco.mj_forward(model, data)
    ball = mujoco.mj_name2id(model, mujoco.mjtObj.mjOBJ_BODY, "sample_ball")
    previous_contact = False
    first_contact = None
    samples = []
    for step in range(STEPS * refinement + 1):
        if step:
            mujoco.mj_step(model, data)
            if observe_current_position:
                # mj_step can leave position/contacts cached at the pre-integration
                # state. Match them to data.time for this comparison, without
                # changing the observation semantics of the v1 receipt.
                mujoco.mj_fwdPosition(model, data)
        z = float(data.xpos[ball, 2])
        vz = float(data.qvel[2])
        require(math.isfinite(z) and math.isfinite(vz), f"non-finite state at step {step}")
        contact = data.ncon > 0
        if contact and not previous_contact and first_contact is None:
            first_contact = {"step": step, "time_s": round(float(data.time), 6)}
        previous_contact = contact
        if not step % (SAMPLE_EVERY * refinement):
            samples.append({
                "step": step, "time_s": round(float(data.time), 6),
                "center_height_m": round(z, 9), "vertical_speed_m_s": round(vz, 9),
                "contact_count": int(data.ncon),
            })
    require(first_contact and 0.15 < first_contact["time_s"] < 0.4, "contact outside expected time")
    require(samples[0]["center_height_m"] == 0.3, "unexpected starting height")
    require(abs(samples[-1]["center_height_m"] - 0.05) < 0.002, "unexpected final height")
    require(abs(samples[-1]["vertical_speed_m_s"]) < 0.0001, "ball did not settle")
    require(samples[-1]["contact_count"] > 0, "no final contact")
    return {"actuator_count": model.nu, "sensor_count": model.nsensor,
            "first_contact": first_contact, "samples": samples}

def make_receipt():
    import mujoco

    scene_bytes = SCENE.read_bytes()
    first, second = replay(mujoco, scene_bytes), replay(mujoco, scene_bytes)
    require(first == second, "fresh simulations differ")
    return {
        "schema": "arthera.passive_tabletop_smoke.v1",
        "engine": "MuJoCo", "engine_version": mujoco.__version__,
        "simulation_only": True, "headless": True, "steps": STEPS,
        "scene_sha256": hashlib.sha256(scene_bytes).hexdigest(),
        "identical_replays_same_process": True,
        **first,
    }


def summarize_timestep_difference(coarse, fine):
    coarse_samples, fine_samples = coarse["samples"], fine["samples"]
    times = [sample["time_s"] for sample in coarse_samples]
    require(
        len(times) > 1
        and times == [sample["time_s"] for sample in fine_samples]
        and all(a < b for a, b in zip(times, times[1:])),
        "timestep runs do not share an increasing sample schedule",
    )
    require(
        all(run["actuator_count"] == run["sensor_count"] == 0 for run in (coarse, fine)),
        "timestep comparison requires two passive runs",
    )
    require(
        all(
            math.isfinite(sample[key])
            for samples in (coarse_samples, fine_samples)
            for sample in samples
            for key in ("center_height_m", "vertical_speed_m_s")
        ),
        "timestep comparison received a non-finite sample",
    )

    def summary(run):
        ending = run["samples"][-1]
        return {
            "steps": ending["step"],
            "timestep_s": round(ending["time_s"] / ending["step"], 9),
            "first_contact": run["first_contact"],
            "final_height_m": ending["center_height_m"],
            "final_vertical_speed_m_s": ending["vertical_speed_m_s"],
        }

    return {
        "coarse": summary(coarse),
        "fine": summary(fine),
        "common_sample_count": len(times),
        "final_sample_time_s": times[-1],
        "absolute_first_contact_difference_s": round(
            abs(coarse["first_contact"]["time_s"] - fine["first_contact"]["time_s"]), 9
        ),
        "absolute_final_height_difference_m": round(abs(
            coarse_samples[-1]["center_height_m"] - fine_samples[-1]["center_height_m"]
        ), 9),
        "max_sampled_height_difference_m": round(max(
            abs(a["center_height_m"] - b["center_height_m"])
            for a, b in zip(coarse_samples, fine_samples)
        ), 9),
    }


def make_timestep_comparison():
    import mujoco

    scene_bytes = SCENE.read_bytes()
    coarse = replay(mujoco, scene_bytes, observe_current_position=True)
    fine = replay(mujoco, scene_bytes, refinement=2, observe_current_position=True)
    return {
        "schema": "arthera.passive_tabletop_timestep_comparison.v1",
        "engine": "MuJoCo",
        "engine_version": mujoco.__version__,
        "scene_sha256": hashlib.sha256(scene_bytes).hexdigest(),
        "simulation_only": True,
        "headless": True,
        "interpretation": "two_timestep_sensitivity_only",
        **summarize_timestep_difference(coarse, fine),
    }


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate receipt field: {key}")
        result[key] = value
    return result


def load_receipt(path):
    with path.open("rb") as f:
        receipt_bytes = f.read(MAX_RECEIPT_BYTES + 1)
    require(len(receipt_bytes) <= MAX_RECEIPT_BYTES, "receipt exceeds 64 KiB")
    return json.loads(receipt_bytes.decode("utf-8"), object_pairs_hook=unique_object)


def verify_receipt(saved, fresh, path="$", tolerance=None):
    """Compare against a new replay; numeric tolerances apply only to sampled state."""
    if tolerance is not None:
        require(
            type(saved) in (int, float)
            and fresh - tolerance <= saved <= fresh + tolerance,
            f"{path}: differs beyond absolute tolerance {tolerance}",
        )
        return

    require(type(saved) is type(fresh), f"{path}: unexpected value type")
    if isinstance(fresh, dict):
        require(saved.keys() == fresh.keys(), f"{path}: unexpected or missing fields")
        for key, value in fresh.items():
            # Only height and velocity within samples admit rounding differences.
            limit = TOLERANCES.get(key) if path.startswith("$.samples[") else None
            verify_receipt(saved[key], value, f"{path}.{key}", limit)
    elif isinstance(fresh, list):
        require(len(saved) == len(fresh), f"{path}: unexpected length")
        for i, value in enumerate(fresh):
            verify_receipt(saved[i], value, f"{path}[{i}]")
    else:
        require(saved == fresh, f"{path}: value differs from fresh replay")


def positive_finite_meters(value):
    try:
        meters = float(value)
    except ValueError:
        raise argparse.ArgumentTypeError("expected a positive finite value in meters") from None
    if not math.isfinite(meters) or meters <= 0:
        raise argparse.ArgumentTypeError("expected a positive finite value in meters")
    return meters


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--verify", type=Path, metavar="RECEIPT",
                        help="compare a saved receipt against a fresh offline replay")
    mode.add_argument("--compare-timesteps", action="store_true",
                      help="compare the fixed scene at its default and half timestep")
    parser.add_argument("--max-height-difference-m", type=positive_finite_meters, metavar="METERS",
                        help="opt in to a regression budget on the reported maximum sampled difference")
    args = parser.parse_args()
    budget = args.max_height_difference_m
    if budget is not None and not args.compare_timesteps:
        parser.error("--max-height-difference-m requires --compare-timesteps")
    exit_code = 0
    try:
        if args.compare_timesteps:
            result = make_timestep_comparison()
            if budget is not None:
                observed = result["max_sampled_height_difference_m"]
                within_budget = observed <= budget
                result["regression_gate"] = {
                    "max_height_difference_m": budget,
                    "observed_max_sampled_height_difference_m": observed,
                    "within_budget": within_budget,
                }
                if not within_budget:
                    exit_code = 3
        elif args.verify is None:
            result = make_receipt()
        else:
            saved = load_receipt(args.verify)
            fresh = make_receipt()
            verify_receipt(saved, fresh)
            result = {
                "schema": "arthera.passive_tabletop_verification.v1",
                "verified": True,
                "simulation_only": True,
                "engine_version": fresh["engine_version"],
                "scene_sha256": fresh["scene_sha256"],
                "absolute_sample_tolerances": TOLERANCES,
            }
    except ImportError:
        parser.exit(1, "Install the optional MuJoCo dependency; see the example README.\n")
    except (OSError, ValueError, RecursionError) as exc:
        parser.exit(1, f"Passive tabletop check failed: {exc}\n")
    print(json.dumps(result, indent=2, sort_keys=True))
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
