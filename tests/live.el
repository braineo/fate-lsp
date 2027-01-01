;;; live.el --- helpers for tests/live.py, loaded into a real Emacs frame  -*- lexical-binding: t -*-

(dolist (dir (split-string (or (getenv "LIVE_LOAD_PATH") "") ":" t)) (add-to-list 'load-path dir))
(require 'fate-lsp-mode)
(require 'server)
(require 'json)                         ; what the driver reads values with
(setq fate-lsp-program (expand-file-name "target/release/fate-lsp")
      fate-lsp-config-file (getenv "LIVE_CONFIG")
      confirm-kill-processes nil
      make-backup-files nil
      auto-save-default nil
      create-lockfiles nil
      completion-styles '(basic substring)
      ;; Off by default; on here so that hovers can be read from ElDoc's buffer.
      fate-lsp-eldoc-hover t
      ;; On by default; off here so that signatures can be read there too.
      fate-lsp-signature-popup nil
      server-name (getenv "LIVE_SERVER"))
;; Space is text in prompts, as it is with any completion UI people use.
(define-key minibuffer-local-completion-map " " nil)
(when (require 'corfu nil t)
  (setq corfu-auto t corfu-auto-delay 0.1 corfu-auto-prefix 1)
  (keymap-set corfu-map "TAB" #'corfu-insert)
  (global-corfu-mode 1))
(when (require 'flycheck nil t) (global-flycheck-mode 1))
(server-start)

(defmacro live-in (&rest body)
  "Run BODY in the buffer the user is looking at (the minibuffer does not count)."
  `(with-current-buffer (window-buffer (or (minibuffer-selected-window) (selected-window))) ,@body))
(defun live-keys (keys)
  "Queue KEYS for the command loop, as if typed."
  (setq unread-command-events (append unread-command-events (listify-key-sequence (kbd keys))))
  t)
(defun live-prompt ()
  (and (active-minibuffer-window) (with-current-buffer (window-buffer (active-minibuffer-window)) (minibuffer-prompt))))
(defun live-choices ()
  "The candidates of the open prompt, one per line."
  (with-current-buffer (window-buffer (active-minibuffer-window))
    (mapconcat #'identity (all-completions "" minibuffer-completion-table minibuffer-completion-predicate) "\n")))
(defun live-ready ()
  (live-in (let ((servers (plist-get fate-lsp--info :servers)))
             (and servers (cl-every (lambda (s) (equal (plist-get s :state) "ready")) servers)))))
(defun live-busy () (and (cl-some #'cdr fate-lsp--progress) t))
(defun live-overlays (property)
  (live-in (cl-count-if (lambda (o) (overlay-get o property)) (overlays-in (point-min) (point-max)))))
(defun live-hints () (live-overlays 'fate-lsp-inlay))
(defun live-text (buffer) (and (get-buffer buffer) (with-current-buffer buffer (buffer-string))))
(defun live-where ()
  (live-in (format "%s:%d:%s" (buffer-name) (line-number-at-pos) (string-trim (or (thing-at-point 'line t) "")))))
(defun live-errors ()
  "The diagnostics shown in the buffer, one per line."
  (live-in (if (bound-and-true-p flycheck-mode)
               (mapconcat (lambda (e) (format "%d: %s" (flycheck-error-line e) (flycheck-error-message e)))
                          flycheck-current-errors "\n")
             (mapconcat (lambda (d) (format "%d: %s" (line-number-at-pos (flymake-diagnostic-beg d)) (flymake-diagnostic-text d)))
                        (and (bound-and-true-p flymake-mode) (flymake-diagnostics)) "\n"))))
(defun live-popup ()
  "The first candidates of the completion popup, space separated."
  (and completion-in-region-mode (bound-and-true-p corfu--candidates)
       (mapconcat #'substring-no-properties (seq-take corfu--candidates 8) " ")))

;; What was sent to the core, newest first, for explaining a failure.
(defvar live-sent nil)
(advice-add 'fate-lsp--send :before
            (lambda (&rest m)
              (push (format "%s %s v%s %s" (plist-get m :m) (or (plist-get m :kind) "") (plist-get m :version)
                            (if (equal (plist-get m :m) "change") (format "%S" (plist-get m :text)) ""))
                    live-sent)))
(defun live-sent () (mapconcat #'identity (reverse (seq-take live-sent 12)) "\n"))
;; Pages a server asks for are recorded, not opened in the user's browser.
(defvar live-url nil)
(setq browse-url-browser-function (lambda (url &rest _) (setq live-url url)))
(defun live-shown (part)
  "Name, mode and text of the first buffer fate-lsp made whose name has PART."
  (cl-some (lambda (b) (and (string-prefix-p "*fate-lsp: " (buffer-name b)) (string-search part (buffer-name b))
                            (with-current-buffer b (format "%s|%s|%s" (buffer-name) major-mode (buffer-string)))))
           (buffer-list)))

;; Never outlive the test: close even if the driver was killed or forgot.
(run-at-time (string-to-number (or (getenv "LIVE_LIFETIME") "420")) nil
             (lambda () (kill-emacs 1)))
