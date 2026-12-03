# Native runtime skill discovery

The Go runtime parses the catalog's scalar `name` and `description` frontmatter,
including folded `>` / `>-` and literal `|` / `|-` descriptions. This is a bounded
frontmatter reader, not a general YAML interpreter. Continuations stop at the
next top-level key so policy/metadata fields do not become trigger text.

The model-facing index now includes up to 64 discovered skills, rather than 15.
A larger installation gets an explicit omitted-count notice instead of silently
appearing to contain only the first subset. Existing discovery root precedence,
explicit `$skill-name` invocation, tool alias mapping, and host authorization
remain in effect. An index entry is discovery metadata, not proof that the model
loaded or followed the workflow; behavioral evaluation needs runtime events and
actual task artifacts.

Regression tests cover folded multilingual descriptions, literal scalar values,
metadata boundaries, and an installation with more than fifteen skills.
