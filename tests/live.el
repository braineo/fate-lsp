;;; live.el --- helpers for tests/live.py, loaded into a real Emacs frame  -*- lexical-binding: t -*-

(require 'fate-lsp-mode)
(require 'server)
(setq fate-lsp-server-path (expand-file-name "target/release/fate-lsp")
      fate-lsp-config-file (getenv "LIVE_CONFIG")
      fate-lsp-diagnostics-frontend 'flymake
      confirm-kill-processes nil
      server-name (getenv "LIVE_SERVER"))
(server-start)

(defmacro live-in (&rest body)
  "Run BODY in the buffer the user is looking at (the minibuffer does not count)."
  `(with-current-buffer (window-buffer (minibuffer-selected-window)) ,@body))
(defun live-keys (keys)
  "Queue KEYS for the command loop, as if typed."
  (setq unread-command-events (append unread-command-events (listify-key-sequence (kbd keys))))
  t)
(defun live-prompt ()
  (and (active-minibuffer-window) (with-current-buffer (window-buffer (active-minibuffer-window)) (minibuffer-prompt))))
(defun live-ready ()
  (live-in (let ((servers (plist-get fate-lsp--info :servers)))
             (and servers (cl-every (lambda (s) (equal (plist-get s :state) "ready")) servers)))))
(defun live-busy () (and (cl-some #'cdr fate-lsp--progress) t))
(defun live-hints ()
  (live-in (cl-count-if (lambda (o) (overlay-get o 'fate-lsp-inlay)) (overlays-in (point-min) (point-max)))))
(defun live-text (buffer) (and (get-buffer buffer) (with-current-buffer buffer (buffer-string))))

;; What was sent to the core, newest first, for explaining a failure.
(defvar live-sent nil)
(advice-add 'fate-lsp--send :before
            (lambda (&rest m)
              (push (format "%s %s v%s %s" (plist-get m :m) (or (plist-get m :kind) "") (plist-get m :version)
                            (if (equal (plist-get m :m) "change") (format "%S" (plist-get m :text)) ""))
                    live-sent)))
(defun live-sent () (mapconcat #'identity (reverse (seq-take live-sent 12)) "\n"))
