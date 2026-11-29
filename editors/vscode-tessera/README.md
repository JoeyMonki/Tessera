# Tessera VSCode Extension

Provides `.tsr` syntax highlighting, bracket/comment configuration, and pairs with `tessera lsp` for real-time Tier 1 + Tier 2 diagnostics, hover Shell/contract previews, jump-to-definition, document symbols, and canonical formatting.

## Local Installation

Copy or symlink `editors/vscode-tessera/` into your VSCode/IDE extensions directory:

```bash
# Windows PowerShell
Copy-Item -Recurse editors\vscode-tessera "$env:USERPROFILE\.vscode\extensions\tessera-lang-1.0.0"
```

Then reload the editor window and open any `.tsr` file!
