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
