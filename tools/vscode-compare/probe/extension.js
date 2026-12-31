// Asks VS Code's own providers the questions in PROBE_SPEC and writes the answers as JSON.
const vscode = require('vscode'); const fs = require('fs');
exports.activate = async () => {
  const spec = JSON.parse(fs.readFileSync(process.env.PROBE_SPEC)); const out = {};
  const uri = vscode.Uri.file(spec.file);
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(uri));
  const P = a => new vscode.Position(a[0], a[1]);
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const run = (cmd, ...args) => vscode.commands.executeCommand(cmd, uri, ...args);
  let last = -1, stable = 0;   // indexing is done when the reference count stops changing
  for (let i = 0; i < 60 && stable < 3; i++) {
    await sleep(2000); let r = [];
    try { r = await run('vscode.executeReferenceProvider', P(spec.p0)) || []; } catch (e) {}
    stable = (r.length > 0 && r.length === last) ? stable + 1 : 0; last = r.length;
  }
  const loc = l => { const u = l.targetUri || l.uri, r = l.targetSelectionRange || l.range; return [u.fsPath, r.start.line, r.start.character]; };
  const md = c => typeof c === 'string' ? c : c.value;
  const t = async (name, f) => { const s = Date.now(); try { out[name] = await f(); } catch (e) { out[name] = {error: String(e)}; } out[name + '_ms'] = Date.now() - s; };
  await t('hover', async () => (await run('vscode.executeHoverProvider', P(spec.p0))).map(h => h.contents.map(md).join('\n')));
  await t('definition', async () => (await run('vscode.executeDefinitionProvider', P(spec.def))).map(loc));
  await t('type-definition', async () => (await run('vscode.executeTypeDefinitionProvider', P(spec.typedef))).map(loc));
  await t('implementation', async () => (await run('vscode.executeImplementationProvider', P(spec.p0))).map(loc));
  await t('references', async () => (await run('vscode.executeReferenceProvider', P(spec.p0))).map(loc));
  await t('document-symbol', async () => { const flat = []; const walk = xs => xs.forEach(x => { flat.push([x.name, (x.selectionRange || x.location.range).start.line]); if (x.children) walk(x.children); }); walk(await run('vscode.executeDocumentSymbolProvider')); return flat; });
  await t('workspace-symbol', async () => (await vscode.commands.executeCommand('vscode.executeWorkspaceSymbolProvider', spec.query)).map(s => [s.name, s.location.uri.fsPath, s.location.range.start.line]));
  await t('signature-help', async () => { const s = await run('vscode.executeSignatureHelpProvider', P(spec.sig)); const sig = s.signatures[s.activeSignature]; return {label: sig.label, param: (sig.parameters[sig.activeParameter ?? s.activeParameter] || {}).label}; });
  await t('inlay-hint', async () => (await run('vscode.executeInlayHintProvider', new vscode.Range(P([0, 0]), P([80, 0])))).map(h => [h.position.line, h.position.character, typeof h.label === 'string' ? h.label : h.label.map(p => p.value).join('')]));
  await t('rename', async () => (await run('vscode.executeDocumentRenameProvider', P(spec.p0), 'on_note')).entries().map(([u, edits]) => [u.fsPath, edits.map(x => [x.range.start.line, x.range.start.character, x.range.end.line, x.range.end.character, x.newText])]));
  await t('code-action', async () => (await run('vscode.executeCodeActionProvider', new vscode.Range(P(spec.p0), P(spec.p0)))).map(a => [a.title, a.kind && a.kind.value]));
  await t('formatting', async () => (await run('vscode.executeFormatDocumentProvider', {tabSize: 4, insertSpaces: true}) || []).length);
  const edit = new vscode.WorkspaceEdit(); edit.insert(uri, P([spec.line, 0]), spec.insert); await vscode.workspace.applyEdit(edit);
  await sleep(1500);
  await t('completion', async () => (await run('vscode.executeCompletionItemProvider', P(spec.comp))).items.map(i => [typeof i.label === 'string' ? i.label : i.label.label, i.sortText || '', i.filterText || '']));
  fs.writeFileSync(spec.out, JSON.stringify(out));
  await vscode.commands.executeCommand('workbench.action.files.revert');
  await sleep(500);
  await vscode.commands.executeCommand('workbench.action.quit');
};
