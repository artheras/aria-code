"""Optional headless MuJoCo check for a passive tabletop scene."""
import hashlib
import json
import math
from pathlib import Path

import mujoco

SCENE = Path(__file__).with_name("bench.xml")
STEPS = 1000

def replay():
    model = mujoco.MjModel.from_xml_path(str(SCENE))
    assert model.nu == 0 and model.nsensor == 0
    data = mujoco.MjData(model)
    mujoco.mj_forward(model, data)
    ball = mujoco.mj_name2id(model, mujoco.mjtObj.mjOBJ_BODY, "sample_ball")
    previous_contact = False
    first_contact = None
    samples = []
    for step in range(STEPS + 1):
        if step:
            mujoco.mj_step(model, data)
        z = float(data.xpos[ball, 2])
        vz = float(data.qvel[2])
        assert math.isfinite(z) and math.isfinite(vz)
        contact = data.ncon > 0
        if contact and not previous_contact and first_contact is None:
            first_contact = {"step": step, "time_s": round(float(data.time), 6)}
        previous_contact = contact
        if not step % 50:
            samples.append({
                "step": step, "time_s": round(float(data.time), 6),
                "center_height_m": round(z, 9), "vertical_speed_m_s": round(vz, 9),
                "contact_count": int(data.ncon),
            })
    assert first_contact and 0.15 < first_contact["time_s"] < 0.4
    assert samples[0]["center_height_m"] == 0.3
    assert abs(samples[-1]["center_height_m"] - 0.05) < 0.002
    assert abs(samples[-1]["vertical_speed_m_s"]) < 0.0001
    assert samples[-1]["contact_count"] > 0
    return {"actuator_count": model.nu, "sensor_count": model.nsensor,
            "first_contact": first_contact, "samples": samples}

def main():
    first, second = replay(), replay()
    assert first == second
    print(json.dumps({
        "schema": "arthera.passive_tabletop_smoke.v1",
        "engine": "MuJoCo", "engine_version": mujoco.__version__,
        "simulation_only": True, "headless": True, "steps": STEPS,
        "scene_sha256": hashlib.sha256(SCENE.read_bytes()).hexdigest(),
        "identical_replays_same_process": True,
        **first,
    }, indent=2, sort_keys=True))

if __name__ == "__main__":
    main()
