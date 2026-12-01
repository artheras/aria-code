// Aria Code VS Code extension. Talks to the local aria-native binary.
'use strict';

const vscode = require('vscode');
const { execFile } = require('child_process');
const os = require('os');

let statusBarItem;
let outputChannel;
let webviewViewRef = null;

function getConfiguredCommand(key, fallback) {
  const cfg = vscode.workspace.getConfiguration('ariaCode');
  const configured = String(cfg.get(key, '') || '').trim();
  return configured || fallback;
}

function getActiveWorkspacePath() {
  const folders = vscode.workspace.workspaceFolders;
  if (folders && folders.length > 0) {
    return folders[0].uri.fsPath;
  }
  return os.homedir();
}

function parseJsonlOutput(stdout) {
  let answer = '';
  for (const line of String(stdout || '').split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed.startsWith('{')) continue;
    try {
      const ev = JSON.parse(trimmed);
      if (ev.type === 'answer.delta' && typeof ev.text === 'string') {
        answer += ev.text;
      } else if (ev.type === 'turn.completed' && typeof ev.answer === 'string' && !answer) {
        answer = ev.answer;
      }
    } catch (_) {}
  }
  return answer.trim() || String(stdout || '').trim();
}

function runFile(command, args, timeout) {
  const cwd = getActiveWorkspacePath();
  return new Promise((resolve, reject) => {
    execFile(command, args, { cwd, timeout, maxBuffer: 4 * 1024 * 1024 }, (err, stdout, stderr) => {
      const out = String(stdout || '');
      const errText = String(stderr || '');
      if (err && !out) {
        reject(new Error((errText || err.message || command + ' failed').trim()));
        return;
      }
      resolve({ stdout: out, stderr: errText, code: err && typeof err.code === 'number' ? err.code : 0 });
    });
  });
}

function runNativeCommand(prompt) {
  const bin = getConfiguredCommand('nativeBinary', 'aria-native');
  const cwd = getActiveWorkspacePath();
  return runFile(bin, ['-C', cwd, 'exec', '--jsonl', prompt], 120000).then((result) => parseJsonlOutput(result.stdout));
}

function runVerify() {
  const bin = getConfiguredCommand('runtimeBinary', 'aria-runtime');
  return runFile(bin, ['verify', '--json'], 180000);
}

async function binaryStatus() {
  const native = getConfiguredCommand('nativeBinary', 'aria-native');
  const runtime = getConfiguredCommand('runtimeBinary', 'aria-runtime');
  const probe = async (command, args) => {
    try {
      await runFile(command, args, 4000);
      return true;
    } catch (_) {
      return false;
    }
  };
  const [nativeOk, runtimeOk] = await Promise.all([
    probe(native, ['--version']),
    probe(runtime, ['version']),
  ]);
  return { nativeOk, runtimeOk };
}

async function refreshStatus() {
  const status = await binaryStatus();
  if (status.nativeOk) {
    statusBarItem.text = '$(check) Aria';
    statusBarItem.backgroundColor = undefined;
    statusBarItem.tooltip = 'aria-native is available';
  } else {
    statusBarItem.text = '$(warning) Aria';
    statusBarItem.backgroundColor = new vscode.ThemeColor('statusBarItem.warningBackground');
    statusBarItem.tooltip = 'aria-native was not found';
  }
  if (webviewViewRef) {
    webviewViewRef.webview.postMessage({ type: 'status', ...status });
  }
  return status;
}

function buildWebviewHtml() {
  return `<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="UTF-8" />
<style>
  :root {
    color-scheme: light dark;
    --bg: var(--vscode-editor-background);
    --fg: var(--vscode-editor-foreground);
    --muted: var(--vscode-descriptionForeground);
    --border: var(--vscode-panel-border, transparent);
    --input: var(--vscode-input-background);
    --button: var(--vscode-button-background);
    --button-fg: var(--vscode-button-foreground);
  }
  * { box-sizing: border-box; }
  body {
    margin: 0; padding: 12px;
    background: var(--bg); color: var(--fg);
    font: 13px/1.45 var(--vscode-font-family, sans-serif);
  }
  h1 { font-size: 13px; font-weight: 600; margin: 0 0 8px; }
  p { margin: 0 0 12px; color: var(--muted); }
  .row { display: flex; gap: 8px; margin-bottom: 12px; }
  button {
    border: 0; border-radius: 4px; padding: 6px 10px; cursor: pointer;
    background: var(--button); color: var(--button-fg); font: inherit;
  }
  button.secondary { background: transparent; color: var(--fg); border: 1px solid var(--border); }
  textarea {
    width: 100%; min-height: 72px; resize: vertical; margin-bottom: 8px;
    background: var(--input); color: var(--fg); border: 1px solid var(--border);
    border-radius: 4px; padding: 8px; font: inherit;
  }
  pre {
    white-space: pre-wrap; word-break: break-word; margin: 0;
    font: 12px/1.45 var(--vscode-editor-font-family, monospace);
  }
  .out { border-top: 1px solid var(--border); padding-top: 10px; }
</style>
</head>
<body>
  <h1>Aria</h1>
  <p id="status">正在检查本机 aria-native。</p>
  <div class="row">
    <button id="review" type="button">审查改动</button>
    <button id="verify" class="secondary" type="button">跑验收</button>
  </div>
  <textarea id="ask" placeholder="问这个仓库一个问题"></textarea>
  <div class="row"><button id="send" type="button">发送</button></div>
  <div class="out"><pre id="output"></pre></div>
  <script>
    const vscode = acquireVsCodeApi();
    const output = document.getElementById('output');
    const status = document.getElementById('status');
    document.getElementById('review').onclick = () => vscode.postMessage({ type: 'review' });
    document.getElementById('verify').onclick = () => vscode.postMessage({ type: 'verify' });
    document.getElementById('send').onclick = () => {
      const text = document.getElementById('ask').value.trim();
      if (text) vscode.postMessage({ type: 'ask', text });
    };
    window.addEventListener('message', (event) => {
      const msg = event.data || {};
      if (msg.type === 'status') {
        status.textContent = msg.nativeOk
          ? 'aria-native 可用。审查和提问走本机命令，不连接金融后台。'
          : '找不到 aria-native。把 ariaCode.nativeBinary 指到本机可执行文件。';
      }
      if (msg.type === 'result') {
        output.textContent = (msg.title ? msg.title + '\\n\\n' : '') + (msg.text || '');
      }
      if (msg.type === 'prompt') {
        document.getElementById('ask').value = msg.text || '';
      }
    });
  </script>
</body>
</html>`;
}

async function showResult(title, text) {
  outputChannel.clear();
  outputChannel.appendLine(title);
  outputChannel.appendLine(text);
  outputChannel.show(true);
  if (webviewViewRef) {
    webviewViewRef.webview.postMessage({ type: 'result', title, text });
  }
}

function activate(context) {
  outputChannel = vscode.window.createOutputChannel('Aria Code');
  statusBarItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 50);
  statusBarItem.command = 'aria-code.openPanel';
  statusBarItem.show();
  context.subscriptions.push(outputChannel, statusBarItem);

  context.subscriptions.push(
    vscode.window.registerWebviewViewProvider('aria-code.sidebar', {
      resolveWebviewView(webviewView) {
        webviewViewRef = webviewView;
        webviewView.webview.options = { enableScripts: true };
        webviewView.webview.html = buildWebviewHtml();
        webviewView.webview.onDidReceiveMessage(async (msg) => {
          try {
            if (msg.type === 'review') {
              await showResult('审查', await runNativeCommand('/review'));
            } else if (msg.type === 'verify') {
              const result = await runVerify();
              await showResult('验收', result.stdout || result.stderr);
            } else if (msg.type === 'ask' && msg.text) {
              await showResult('Aria', await runNativeCommand(String(msg.text)));
            }
          } catch (err) {
            const text = err && err.message ? err.message : String(err);
            vscode.window.showErrorMessage('Aria: ' + text);
            await showResult('Aria', text);
          }
        });
        webviewView.onDidDispose(() => {
          if (webviewViewRef === webviewView) webviewViewRef = null;
        });
        refreshStatus();
      },
    })
  );

  context.subscriptions.push(
    vscode.commands.registerCommand('aria-code.openPanel', () => vscode.commands.executeCommand('aria-code.sidebar.focus')),
    vscode.commands.registerCommand('aria-code.analyzeSelection', async () => {
      const editor = vscode.window.activeTextEditor;
      if (!editor || editor.selection.isEmpty) {
        vscode.window.showWarningMessage('Aria: 先选中一段文本');
        return;
      }
      const text = editor.document.getText(editor.selection).trim();
      await vscode.commands.executeCommand('aria-code.sidebar.focus');
      const prompt = '阅读下面这段内容，指出问题和建议，不要修改文件：\n\n' + text.slice(0, 4000);
      if (webviewViewRef) webviewViewRef.webview.postMessage({ type: 'prompt', text: prompt });
      try {
        await showResult('选区', await runNativeCommand(prompt));
      } catch (err) {
        vscode.window.showErrorMessage('Aria: ' + err.message);
      }
    }),
    vscode.commands.registerCommand('aria-code.nativeReview', async () => {
      try {
        await showResult('审查', await runNativeCommand('/review'));
      } catch (err) {
        vscode.window.showErrorMessage('Aria Native Review failed: ' + err.message);
      }
    }),
    vscode.commands.registerCommand('aria-code.verifyChange', async () => {
      try {
        const result = await runVerify();
        await showResult('验收', result.stdout || result.stderr);
      } catch (err) {
        vscode.window.showErrorMessage('Aria verify failed: ' + err.message);
      }
    }),
    vscode.commands.registerCommand('aria-code.nativeDoctor', async () => {
      try {
        await showResult('诊断', await runNativeCommand('/doctor'));
      } catch (err) {
        vscode.window.showErrorMessage('Aria Native Doctor failed: ' + err.message);
      }
    }),
    vscode.commands.registerCommand('aria-code.openCanvas', async () => {
      vscode.window.showInformationMessage('Aria Canvas 仍由 aria-native /canvas 提供。请在终端运行 aria-native /canvas。');
    })
  );

  refreshStatus();
}

function deactivate() {
  if (statusBarItem) statusBarItem.dispose();
  if (outputChannel) outputChannel.dispose();
}

module.exports = { activate, deactivate, parseJsonlOutput };
