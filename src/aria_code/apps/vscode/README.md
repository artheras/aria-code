# Aria Code — VS Code

侧栏调用本机 `aria-native` 和 `aria-runtime`。它不连接金融 HTTP 服务，也不再提供行情或组合面板。

## 要求

- VS Code 1.85 或更高版本
- `aria-native` 和 `aria-runtime` 在 `PATH` 中，或在设置里填写路径

设置项：

- `ariaCode.nativeBinary`：默认 `aria-native`。审查和提问使用 `aria-native exec --jsonl`。
- `ariaCode.runtimeBinary`：默认 `aria-runtime`。验收使用 `aria-runtime verify --json`。

## 能做的事

| 命令 | 作用 |
| --- | --- |
| 侧栏「审查改动」 / `Aria: Run Native Code Review` | 运行 `/review` |
| 侧栏「跑验收」 / `Aria: Verify Change` | 收集当前改动并运行项目自己的验收命令 |
| 侧栏输入框 | 把问题交给 `aria-native`，不改文件除非你在问题里要求并在终端里批准 |
| `Aria: Analyze with Aria AI` | 把编辑器选区发给 `aria-native` |

`verified` 只有在验收命令全部以退出码 0 结束时才为真。没有配置命令时它是 null，不能当成通过。
