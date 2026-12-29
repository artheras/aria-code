# 3D Modeling Workflow (`/skill 3d-modeling`)

Aria Code keeps its core CLI zero-dependency while supporting **code-first 3D modeling** through the built-in `3d-modeling` skill, optional local toolchains (`openscad` / `blender`), and external MCP servers.

## 1. Check Available Tools

Inside `aria` (or from the shell), run:

```bash
aria doctor
```

The `modeling_3d` check reports whether `openscad` and/or `blender` are installed. Even with neither installed, you can still generate interactive **single-file Three.js HTML** previews.

## 2. Three Supported Paths

Activate the built-in workflow inside a session with:

```text
/skill 3d-modeling <describe the part, scene, or preview>
```

| Use Case | Stack | Output |
| :--- | :--- | :--- |
| **Parametric CAD / 3D printing** | OpenSCAD (`.scad`) or CadQuery / `build123d` | `.stl`, `.3mf`, `.step`, preview `.png` |
| **Scenes & 3D assets** | Headless Blender Python (`bpy`) | `.glb`, `.obj`, multi-angle `.png` |
| **Interactive browser preview** | Standalone Three.js HTML (`OrbitControls`) | `.html` (zero local CAD install) |

### Example Prompts

- **OpenSCAD bracket**: `/skill 3d-modeling Create a parameterized L-bracket (60×40×30mm, 4mm wall, two M4 mounting holes) in OpenSCAD, export STL, and render an isometric preview PNG.`
- **Blender scene**: `/skill 3d-modeling Write a headless Blender bpy script for a minimalist matte desk lamp, export desk_lamp.glb, and render a preview frame.`
- **Three.js preview**: `/skill 3d-modeling Build a single-file Three.js HTML viewer for a modular warehouse shelving bay with OrbitControls and dimension labels.`

## 3. Connect External 3D MCP Servers

If you run a dedicated Blender or OpenSCAD MCP server, register it in `.aria/mcp.json` and inspect/connect it via `/mcp`:

```json
{
  "mcpServers": {
    "blender": {
      "command": "uvx",
      "args": ["blender-mcp"]
    }
  }
}
```

## 4. Built-in 3D & Physics Verification Tools

The native `aria` binary includes zero-dependency geometry and physics checks (no Python runtime required):

```bash
# Inspect mesh triangle count, bounding box, watertightness, manifold edges, area, and volume
aria -C . tool inspect_3d_asset '{"path":"model.obj"}'

# Exact AABB box-box / box-sphere / sphere-sphere clearance with explicit frame_id and up_axis
aria -C . tool solve_spatial_constraints '{"operation":"collision_check","frame_id":"base_link","up_axis":"z","objects":[{"name":"panel_a","type":"box","position":[0,0,0],"size":[0.04,1,1]},{"name":"panel_b","type":"box","position":[0.2,0,0],"size":[0.04,1,1]}]}'

# Direct physical service solve via stdin
echo '{"operation":"collision_check","objects":[...]}' | aria physical solve
```

When the coding agent writes files with `write_file`:
- `.obj`, `.stl`, `.gltf`, and `.glb` outputs automatically include `mesh_check` (and `mesh_warning` for 0 triangles or non-watertight geometry).
- `.html` / `.htm` files containing `<canvas>` automatically run static sanity checks (`html_warnings`) for missing `requestAnimationFrame()` or declared-but-uncalled `update*()` functions.
- Additional physics tools available to the agent: `smooth_trajectory` and `validate_velocity`.
