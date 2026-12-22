// Firefly VS Code extension: starts `firefly lsp`, adds run/build/test/watch commands and a
// debugger (type "firefly"): the program is built with debug info (`firefly debug
// --build-only`), then run under gdb's debug adapter (`gdb -i dap`, gdb 14+) or lldb-dap on
// macOS; breakpoints, stepping, call stack and variables use the .ffx source lines.
const vscode = require('vscode');
const cp = require('child_process');
const os = require('os');
const path = require('path');
const { LanguageClient, TransportKind } = require('vscode-languageclient/node');

let client;

function fireflyPath() {
  return vscode.workspace.getConfiguration('firefly').get('path') || 'firefly';
}

function runInTerminal(args) {
  const ed = vscode.window.activeTextEditor;
  if (!ed || ed.document.languageId !== 'firefly') {
    vscode.window.showErrorMessage('Open a .ffx file first.');
    return;
  }
  ed.document.save().then(() => {
    const term = vscode.window.terminals.find(t => t.name === 'Firefly') || vscode.window.createTerminal('Firefly');
    term.show();
    term.sendText(`"${fireflyPath()}" ${args} "${ed.document.fileName}"`);
  });
}

function activate(context) {
  const serverOptions = {
    command: fireflyPath(),
    args: ['lsp'],
    transport: TransportKind.stdio,
  };
  const clientOptions = {
    documentSelector: [{ scheme: 'file', language: 'firefly' }],
  };
  client = new LanguageClient('firefly', 'Firefly Language Server', serverOptions, clientOptions);
  client.start();
  context.subscriptions.push(
    vscode.commands.registerCommand('firefly.run', () => runInTerminal('run')),
    vscode.commands.registerCommand('firefly.build', () => runInTerminal('build')),
    vscode.commands.registerCommand('firefly.test', () => {
      const term = vscode.window.terminals.find(t => t.name === 'Firefly') || vscode.window.createTerminal('Firefly');
      term.show();
      term.sendText(`"${fireflyPath()}" test`);
    }),
    vscode.commands.registerCommand('firefly.watch', () => runInTerminal('watch')),
    vscode.commands.registerCommand('firefly.debug', () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      vscode.debug.startDebugging(vscode.workspace.workspaceFolders ? vscode.workspace.workspaceFolders[0] : undefined,
        { type: 'firefly', request: 'launch', name: 'Debug Firefly program', program: ed.document.fileName });
    }),
    vscode.debug.registerDebugConfigurationProvider('firefly', new FireflyDebugConfig()),
    vscode.debug.registerDebugAdapterDescriptorFactory('firefly', new FireflyDebugAdapter()),
  );
}

// Builds the program with debug info and points the launch configuration at the executable.
class FireflyDebugConfig {
  resolveDebugConfiguration(folder, config) {
    if (!config.type && !config.request) {
      const ed = vscode.window.activeTextEditor;
      if (!ed || ed.document.languageId !== 'firefly') return undefined;
      config = { type: 'firefly', request: 'launch', name: 'Debug Firefly program', program: ed.document.fileName };
    }
    return config;
  }
  async resolveDebugConfigurationWithSubstitutedVariables(folder, config) {
    const src = config.program;
    if (!src || !src.endsWith('.ffx')) {
      vscode.window.showErrorMessage('Firefly debug: "program" must be a .ffx file.');
      return undefined;
    }
    await vscode.workspace.saveAll(false);
    const exe = path.join(os.tmpdir(), `firefly-debug-${process.pid}-${path.basename(src, '.ffx')}${process.platform === 'win32' ? '.exe' : ''}`);
    const built = await new Promise((resolve) => {
      cp.execFile(fireflyPath(), ['debug', '--build-only', exe, src], { cwd: config.cwd || path.dirname(src) }, (err, stdout, stderr) => {
        if (err) {
          vscode.window.showErrorMessage('Firefly: the program does not compile:\n' + (stderr || err.message));
          resolve(false);
        } else resolve(true);
      });
    });
    if (!built) return undefined;
    // gdb's and lldb-dap's launch request
    config.fireflySource = src;
    config.program = exe;
    config.args = config.args || [];
    config.cwd = config.cwd || path.dirname(src);
    if (config.stopAtEntry) config.stopAtBeginningOfMainSubprogram = true;
    return config;
  }
}

class FireflyDebugAdapter {
  createDebugAdapterDescriptor() {
    const custom = vscode.workspace.getConfiguration('firefly').get('debugAdapter');
    if (custom) {
      const parts = custom.split(' ').filter(Boolean);
      return new vscode.DebugAdapterExecutable(parts[0], parts.slice(1));
    }
    if (process.platform === 'darwin') return new vscode.DebugAdapterExecutable('lldb-dap', []);
    return new vscode.DebugAdapterExecutable('gdb', ['-i', 'dap', '-q']);
  }
}

function deactivate() {
  return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
