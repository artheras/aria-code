"""Container entry points must name modules that exist.

The package moved under src/aria_code/ and the container definitions were not
updated with it. deploy/Dockerfile.relay still did `COPY aria_relay_server.py .` for a
root-level file that has not existed since, so
`docker compose -f deploy/compose.prod.yaml build relay-server` failed on the
COPY — and deploy/compose.yaml still ran `python3 aria_daemon.py` and
`python3 aria_relay_client.py` the same way.

Nothing catches this in CI, because building images is not part of the test
run. These checks are cheap and would have.
"""

import importlib.util
import pathlib
import re
import unittest
from urllib.parse import unquote, urlsplit

import yaml

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Commands supplied by a dependency rather than by this package.
_DEPENDENCY_COMMANDS = {"uvicorn", "gunicorn", "hypercorn", "celery"}


def _importable(module: str) -> bool:
    try:
        return importlib.util.find_spec(module) is not None
    except (ImportError, ModuleNotFoundError, ValueError):
        return False


class ComposeCommandTests(unittest.TestCase):
    def test_every_compose_command_names_a_real_module(self):
        for compose in ("deploy/compose.yaml", "deploy/compose.prod.yaml"):
            path = ROOT / compose
            if not path.exists():
                continue
            text = path.read_text(encoding="utf-8")
            for module in re.findall(r"python3? -m ([\w.]+)", text):
                with self.subTest(compose=compose, module=module):
                    self.assertTrue(_importable(module), f"{module} is not importable")

    def test_no_compose_command_runs_a_bare_root_script(self):
        # `python3 aria_daemon.py` only worked before the src/ move.
        for compose in ("deploy/compose.yaml", "deploy/compose.prod.yaml"):
            path = ROOT / compose
            if not path.exists():
                continue
            text = path.read_text(encoding="utf-8")
            stale = re.findall(r"command:\s*python3? ([\w./]+\.py)", text)
            with self.subTest(compose=compose):
                self.assertEqual(stale, [], f"{compose} runs root-level scripts: {stale}")


class DockerfileTests(unittest.TestCase):
    def _dockerfiles(self):
        # These use the repository root as build context, even when their
        # Dockerfile lives beside deployment configuration or service source.
        return [
            ROOT / name
            for name in (
                "Dockerfile",
                "deploy/Dockerfile.relay",
                "services/go/projectreview/Dockerfile",
            )
        ]

    def test_no_dockerfile_copies_a_file_that_does_not_exist(self):
        for path in self._dockerfiles():
            text = path.read_text(encoding="utf-8")
            for source in re.findall(r"^COPY\s+([^\s]+)\s", text, re.M):
                if any(ch in source for ch in "*?[") or source.startswith("--"):
                    continue
                with self.subTest(dockerfile=path.name, source=source):
                    self.assertTrue(
                        (ROOT / source).exists(),
                        f"{path.name} copies {source}, which is not in the repo",
                    )

    def test_every_dockerfile_cmd_is_runnable(self):
        for path in self._dockerfiles():
            text = path.read_text(encoding="utf-8")
            match = re.search(r"^CMD\s+\[(.+?)\]", text, re.M | re.S)
            if not match:
                continue
            argv = [a.strip().strip('"').strip("'") for a in match.group(1).split(",")]
            with self.subTest(dockerfile=path.name, cmd=argv):
                if "-m" in argv:
                    module = argv[argv.index("-m") + 1]
                    self.assertTrue(_importable(module), f"{module} is not importable")
                elif argv[0] in {"sh", "bash"}:
                    self.assertGreater(len(argv), 1, f"{path.name} has no shell script")
                    script = ROOT / argv[1]
                    self.assertTrue(script.is_file(), f"{path.name} runs missing script {argv[1]}")
                elif argv[0].endswith(".py"):
                    self.fail(f"{path.name} runs a bare script: {argv[0]}")
                elif argv[0] in _DEPENDENCY_COMMANDS:
                    # A command a dependency provides (uvicorn, gunicorn). What
                    # matters is that the app it points at can be imported.
                    target = next((a for a in argv[1:] if ":" in a), "")
                    if target:
                        module = target.split(":")[0]
                        self.assertTrue(_importable(module), f"{module} is not importable")
                else:
                    # Our own console script: it must be declared in pyproject.
                    pyproject = (ROOT / "pyproject.toml").read_text(encoding="utf-8")
                    self.assertIn(
                        f"{argv[0]} =",
                        pyproject,
                        f"{argv[0]} is not a declared console script",
                    )

    def _toml(self, path):
        try:
            import tomllib
        except ImportError:  # Python 3.10
            try:
                import tomli as tomllib
            except ImportError:
                self.skipTest("no TOML parser on this Python")
        return tomllib.loads((ROOT / path).read_text(encoding="utf-8"))

    def _extras(self):
        return self._toml("pyproject.toml")["project"]["optional-dependencies"]

    def test_native_images_contain_every_cargo_workspace_member(self):
        members = self._toml("aria-rs/Cargo.toml")["workspace"]["members"]
        for name in ("Dockerfile", "services/aria-bots/Dockerfile"):
            sources = set(re.findall(r"^COPY\s+(aria-rs/\S+)\s", (ROOT / name).read_text(encoding="utf-8"), re.M))
            for member in members:
                with self.subTest(image=name, member=member):
                    self.assertIn(f"aria-rs/{member}", sources)

    def test_every_installed_extra_is_declared(self):
        # A former Python review image did `pip install ".[service]"` while pyproject had
        # no `service` extra: pip only warns, so the image built without
        # fastapi/uvicorn and its CMD could not start.
        extras = set(self._extras())
        for path in self._dockerfiles():
            text = path.read_text(encoding="utf-8")
            for group in re.findall(r"pip install[^\n]*?\.\[([\w,\s-]+)\]", text):
                for extra in (e.strip() for e in group.split(",")):
                    with self.subTest(dockerfile=path.name, extra=extra):
                        self.assertIn(extra, extras, f"{path.name} installs undeclared extra [{extra}]")

    def test_review_service_extra_carries_the_server_stack(self):
        extras = self._extras()
        names = {re.split(r"[<>=\[ ]", dep, maxsplit=1)[0].lower() for dep in extras["service"]}
        self.assertLessEqual({"fastapi", "uvicorn", "python-multipart"}, names)


class ProductionComposeTests(unittest.TestCase):
    def test_compose_build_paths_and_project_identity_survive_relocation(self):
        for path in (ROOT / "deploy").glob("compose*.yaml"):
            config = yaml.safe_load(path.read_text(encoding="utf-8"))
            self.assertEqual(config["name"], "aria-code")
            for name, service in config["services"].items():
                if build := service.get("build"):
                    context = (path.parent / build["context"]).resolve()
                    with self.subTest(compose=path.name, service=name):
                        self.assertEqual(context, ROOT.resolve())
                        self.assertTrue((context / build["dockerfile"]).is_file())
                for volume in service.get("volumes", []):
                    if volume.startswith("./"):
                        source = volume.split(":", 1)[0]
                        self.assertTrue((path.parent / source).is_file())

    def test_workflow_and_cloudbuild_dockerfile_paths_exist(self):
        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8"))
        for step in workflow["jobs"]["container-images"]["steps"]:
            for source in re.findall(r"docker build -f ([\w./-]+)", step.get("run", "")):
                with self.subTest(step=step["name"], source=source):
                    self.assertTrue((ROOT / source).is_file())
        cloud = yaml.safe_load((ROOT / "cloudbuild.yaml").read_text(encoding="utf-8"))
        dockerfiles = [
            arg.split("=", 1)[1] for step in cloud["steps"] for arg in step.get("args", []) if arg.startswith("--file=")
        ]
        self.assertTrue(dockerfiles)
        for source in dockerfiles:
            self.assertTrue((ROOT / source).is_file())

    def test_relay_receives_event_verification_and_store_settings(self):
        # Both relays refuse unverified Feishu events, so a compose file that
        # does not pass the token/key leaves every event rejected.
        text = (ROOT / "deploy/compose.prod.yaml").read_text(encoding="utf-8")
        for name in ("FEISHU_VERIFICATION_TOKEN", "FEISHU_ENCRYPT_KEY", "RELAY_STORE"):
            with self.subTest(name=name):
                self.assertRegex(text, rf"-\s*{name}=\$\{{{name}")

    def test_caddyfile_has_no_header_up_inside_transport(self):
        # header_up belongs to reverse_proxy itself; inside `transport http {}`
        # Caddy 2 refuses to load the file. WebSockets need no extra headers.
        text = (ROOT / "deploy/Caddyfile").read_text(encoding="utf-8")
        for block in re.findall(r"transport\s+http\s*\{([^}]*)\}", text):
            self.assertNotIn("header_up", block)


class DocumentationPlacementTests(unittest.TestCase):
    def test_relocated_docs_and_navigation_have_resolving_local_links(self):
        paths = [ROOT / "docs/README.md", ROOT / "deploy/README.md"]
        for directory in ("runtime", "migrations", "archive", "development"):
            paths.extend((ROOT / "docs" / directory).rglob("*.md"))
        for path in paths:
            text = path.read_text(encoding="utf-8")
            for href in re.findall(r"!?\[[^\]\n]*\]\(([^\s)]+)", text):
                url = urlsplit(href)
                if url.scheme or url.netloc or not url.path or url.path.startswith("/"):
                    continue
                with self.subTest(document=str(path.relative_to(ROOT)), href=href):
                    self.assertTrue((path.parent / unquote(url.path)).exists())


if __name__ == "__main__":
    unittest.main()
