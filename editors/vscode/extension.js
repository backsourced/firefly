// Firefly VS Code extension: starts `firefly lsp` and adds run/build commands.
const vscode = require('vscode');
const { LanguageClient, TransportKind } = require('vscode-languageclient/node');

let client;

function fireflyPath() {
  return vscode.workspace.getConfiguration('firefly').get('path') || 'firefly';
}

function runInTerminal(args) {
  const ed = vscode.window.activeTextEditor;
  if (!ed || ed.document.languageId !== 'firefly') {
    vscode.window.showErrorMessage('Open a .firefly file first.');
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
  );
}

function deactivate() {
  return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
