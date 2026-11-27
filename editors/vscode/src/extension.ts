import * as vscode from 'vscode';
import { execFile } from 'child_process';
import * as http from 'http';

function config() {
  return vscode.workspace.getConfiguration('novast');
}

function run(args: string[], cwd: string | undefined): Promise<{ stdout: string; stderr: string }> {
  const bin = config().get<string>('path', 'novast');
  return new Promise((resolve, reject) => {
    execFile(bin, args, { cwd, maxBuffer: 64 * 1024 * 1024 }, (err, stdout, stderr) => {
      if (err) {
        const missing = (err as NodeJS.ErrnoException).code === 'ENOENT';
        reject(new Error(missing ? `"${bin}" not found. Install novast or set novast.path.` : stderr.trim() || err.message));
      } else {
        resolve({ stdout, stderr });
      }
    });
  });
}

function cursor(): { file: string; line: number; cwd: string | undefined } | undefined {
  const editor = vscode.window.activeTextEditor;
  if (!editor || editor.document.uri.scheme !== 'file') {
    vscode.window.showWarningMessage('NovAST: open a file first.');
    return undefined;
  }
  const folder = vscode.workspace.getWorkspaceFolder(editor.document.uri);
  return { file: editor.document.uri.fsPath, line: editor.selection.active.line + 1, cwd: folder?.uri.fsPath };
}

async function contextAtCursor(): Promise<string | undefined> {
  const c = cursor();
  if (!c) return undefined;
  const editor = vscode.window.activeTextEditor!;
  if (editor.document.isDirty) await editor.document.save();
  const budget = String(config().get<number>('budget', 4000));
  const { stdout, stderr } = await run(['context', `${c.file}:${c.line}`, '--budget', budget], c.cwd);
  const summary = stderr.trim().split('\n').pop()?.replace('[novast] ', '') ?? '';
  vscode.window.setStatusBarMessage(`NovAST: ${summary}`, 5000);
  return stdout;
}

// ---- bridge: report the cursor so the browser userscript can fetch context ----

let token: string | undefined;
let timer: NodeJS.Timeout | undefined;

async function loadToken(cwd: string | undefined): Promise<string | undefined> {
  if (token) return token;
  try {
    const { stdout } = await run(['token'], cwd);
    token = stdout.trim().split('\n').pop();
  } catch {
    token = undefined;
  }
  return token;
}

function reportFocus(editor: vscode.TextEditor | undefined) {
  if (!config().get<boolean>('bridge.enabled', false) || !editor || editor.document.uri.scheme !== 'file') return;
  clearTimeout(timer);
  timer = setTimeout(async () => {
    const folder = vscode.workspace.getWorkspaceFolder(editor.document.uri);
    const t = await loadToken(folder?.uri.fsPath);
    if (!t) return;
    const body = JSON.stringify({ file: editor.document.uri.fsPath, line: editor.selection.active.line + 1 });
    const req = http.request({
      host: '127.0.0.1',
      port: config().get<number>('bridge.port', 6543),
      path: '/focus',
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body), 'X-NovAST-Token': t },
      timeout: 1000,
    });
    req.on('error', () => undefined); // bridge not running: stay silent
    req.end(body);
  }, 300);
}

export function activate(ctx: vscode.ExtensionContext) {
  const guard = (fn: () => Promise<void>) => async () => {
    try {
      await fn();
    } catch (e) {
      vscode.window.showErrorMessage(`NovAST: ${(e as Error).message}`);
    }
  };
  ctx.subscriptions.push(
    vscode.commands.registerCommand('novast.copyContext', guard(async () => {
      const text = await contextAtCursor();
      if (text !== undefined) {
        await vscode.env.clipboard.writeText(text);
        vscode.window.showInformationMessage('NovAST: context copied.');
      }
    })),
    vscode.commands.registerCommand('novast.showContext', guard(async () => {
      const text = await contextAtCursor();
      if (text !== undefined) {
        const doc = await vscode.workspace.openTextDocument({ content: text, language: 'markdown' });
        await vscode.window.showTextDocument(doc, { preview: true, viewColumn: vscode.ViewColumn.Beside });
      }
    })),
    vscode.commands.registerCommand('novast.copySkeleton', guard(async () => {
      const c = cursor();
      if (!c) return;
      const { stdout } = await run(['skeleton', c.file], c.cwd);
      await vscode.env.clipboard.writeText(stdout);
      vscode.window.showInformationMessage('NovAST: skeleton copied.');
    })),
    vscode.window.onDidChangeTextEditorSelection((e) => reportFocus(e.textEditor)),
    vscode.window.onDidChangeActiveTextEditor((e) => reportFocus(e)),
  );
}

export function deactivate() {
  clearTimeout(timer);
}
