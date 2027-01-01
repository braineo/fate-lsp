;;; demo.el --- the session of the home page, for record.py  -*- lexical-binding: t -*-

;; Loaded by bench/type-bench.el through BENCH_LOAD.  Plain code without a
;; mistake and without TAB, so that every client gets the same keys at the same
;; times and must end with the same text.  All talk to TypeScript's own server.
(defvar demo-root (getenv "DEMO_ROOT"))
(defvar demo-tsc (list (getenv "DEMO_TSC") "--lsp" "--stdio"))
(setq b-script
      '("\r" "const flags = getCheckFlags(symbol);"
        "\r" "const links = getSymbolLinks(symbol);"
        "\r" "if (flags & CheckFlags.Mapped) {"
        "\r" "links.type = getTypeOfMappedSymbol(symbol as MappedSymbol);"
        "\r" "}" "\r"))

(setq treesit-extra-load-path (list (getenv "DEMO_GRAMMARS"))
      typescript-ts-mode-indent-offset 4
      modus-themes-common-palette-overrides '((bg-main "#0b0c10") (fringe unspecified)))
(push '("\\.ts\\'" . typescript-ts-mode) auto-mode-alist)
(setq-default indent-tabs-mode nil)
(setq trusted-content :all)               ; or Flymake stays off in the file
(menu-bar-mode -1)
(load-theme 'modus-vivendi t)
(defun demo-path (name) (expand-file-name name demo-root))

(pcase (getenv "CLIENT")
  ("eglot"
   ;; What is typed stays as typed: lsp-mode's equal is off below, and the others have none on.
   (setq eglot-ignored-server-capabilities '(:documentOnTypeFormattingProvider))
   (with-eval-after-load 'eglot
     (push `(typescript-ts-mode . ,demo-tsc) eglot-server-programs)))
  ("lsp-mode"
   (setq lsp-enable-file-watchers nil lsp-enable-on-type-formatting nil)
   (push (demo-path "lsp-ui") load-path)
   (with-eval-after-load 'lsp-mode
     (require 'lsp-ui)
     (lsp-register-client
      (make-lsp-client :new-connection (lsp-stdio-connection demo-tsc) :priority 99
                       :activation-fn (lsp-activate-on "typescript") :server-id 'tsc))))
  ("lsp-proxy"
   (advice-add 'lsp-proxy-mode :before
               (lambda (&rest _) (setq lsp-proxy-user-languages-config (demo-path "demo/lsp-proxy.toml")))))
  ("lsp-bridge"
   (setq lsp-bridge-user-langserver-dir (demo-path "bridge-servers")
         lsp-bridge-multi-lang-server-extension-list nil
         lsp-bridge-typescript-lsp-server "typescript-go"))
  ("fate" (setq fate-lsp-config-file (demo-path "demo/fate.toml"))))
