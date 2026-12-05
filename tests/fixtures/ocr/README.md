# OCR image fixture

On macOS, generate the deterministic multilingual OCR input without model calls:

```sh
mkdir -p build/native-dev
swift tests/fixtures/ocr/render_fixture.swift build/native-dev/ocr-fixture.png
```

AppKit supplies the font and image renderer. The generated PNG is local build
output and is not committed. Runtime OCR behavior is described in
[native document validation](../../../docs/native-document-validation.md).
