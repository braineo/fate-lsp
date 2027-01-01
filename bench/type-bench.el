;;; type-bench.el --- driven by type_bench.py; see its docstring  -*- lexical-binding: t -*-

;; Plays a scripted editing session into a real project: type a prefix, accept
;; a completion with TAB, mistype, delete a word or a line, carry on.

(setq auto-save-default nil create-lockfiles nil make-backup-files nil
      inhibit-startup-screen t ring-bell-function #'ignore)
(defvar b-client (getenv "CLIENT"))
(defvar b-interval (string-to-number (getenv "KEY_INTERVAL")))
(defvar b-events nil "(TYPE . VALUE) records, newest first.")
(defvar b-buf nil)
(defvar b-queue nil "Remaining script items: events and (tab EXPECTED).")
(defvar b-finish nil)
(when (getenv "BENCH_ELPA")
  (dolist (root (split-string (getenv "BENCH_ELPA") ":" t))
    (dolist (d (directory-files root t "\\`[^.]"))
      (when (file-directory-p d) (add-to-list 'load-path d)))))

;; BENCH_LOAD: a file of your own to load first, to time or trace a run.
(when (getenv "BENCH_LOAD") (load (getenv "BENCH_LOAD")))

(defvar b-script
  '("\r" "let mut names = Vec::new();" "\r"
    "for doc in self.ed" (tab "editor") ".docu" (tab "documents") ".values() {" "\r"
    "na" (tab "names") ".push(doc.version());" "\r" "}" "\r"
    ;; a line typed wrong, killed and retyped
    "let total = nmaes.len();" (keys "C-a" "C-k")
    "let total = na" (tab "names") ".len();" "\r"
    ;; a word typed wrong, deleted and retyped
    "let level = lsp_types::MesageTy" (keys "M-DEL") "MessageTy" (tab "MessageType") ; typos:ignore
    "::INF" (tab "INFO") ";" "\r"
    ;; backspacing over a typo
    "self.edi" (keys "DEL" "DEL" "DEL") "edit" (tab "editor") ".docum" (tab "documents") ".len();" "\r"
    "let params = lsp_types::ShowMessagePa" (tab "ShowMessageParams")
    " { typ: level, message: format!(\"{total}\") };" "\r"))

;; The same session for this repository: BENCH_SCRIPT=fate, with
;; BENCH_FILE=src/session/lifecycle.rs and BENCH_ANCHOR='fn server_exit(&mut self'.
(when (equal (getenv "BENCH_SCRIPT") "fate")
  (setq b-script
        '("\r" "let mut names = Vec::new();" "\r"
          "for doc in self.do" (tab "docs") ".values() {" "\r"
          "na" (tab "names") ".push(doc.version);" "\r" "}" "\r"
          "let total = nmaes.len();" (keys "C-a" "C-k")
          "let total = na" (tab "names") ".len();" "\r"
          "let level = serde_json::Vlaue" (keys "M-DEL") "Val" (tab "Value") ; typos:ignore
          "::Nu" (tab "Null") ";" "\r"
          "self.sx" (keys "DEL") "erv" (tab "servers") ".len();" "\r"
          "let state = State::Rea" (tab "Ready") ";" "\r")))

(defun b-ev (type &optional value) (push (cons type (or value (float-time))) b-events))

(defun b-flatten (script)
  (mapcan (lambda (item)
            (pcase item
              ((pred stringp) (string-to-list item))
              (`(keys . ,keys) (mapcan (lambda (k) (listify-key-sequence (kbd k))) keys))
              (_ (list item))))
          script))

(defun b-top-candidate ()
  "The candidate TAB would insert right now, or nil when no popup is showing."
  (cond
   ((and (bound-and-true-p acm-menu-frame) (fboundp 'acm-frame-visible-p)
         (acm-frame-visible-p acm-menu-frame))
    (plist-get (acm-menu-current-candidate) :label))
   ((and completion-in-region-mode (bound-and-true-p corfu--candidates))
    (nth (max 0 corfu--index) corfu--candidates))))

(defun b-word-before-point ()
  (buffer-substring-no-properties (save-excursion (skip-chars-backward "[:alnum:]_") (point)) (point)))

(defun b-inject (event at)
  "Feed EVENT to the command loop; AT is when the user meant to press it."
  (b-ev "S" at)
  (setq unread-command-events (nconc unread-command-events (list event))))

(defun b-next (at)
  "Run the next script item, which the user means to perform at time AT."
  (run-at-time
   (max 0 (- at (float-time))) nil
   (lambda ()
     (pcase (pop b-queue)
       ('nil (run-with-timer 3 nil b-finish))
       (`(tab ,expected) (b-await expected at 0))
       (`(check ,expected)
        ;; After a TAB: the word before point must be what the user wanted.
        (with-current-buffer b-buf
          (unless (string-prefix-p expected (b-word-before-point))
            (b-ev "X" expected)
            (skip-chars-backward "[:alnum:]_()")
            (delete-region (point) (line-end-position))
            (insert expected)))
        (b-next (float-time)))
       (event (b-inject event at) (b-next (+ at b-interval)))))))

(defun b-await (expected since tries)
  "Wait like a user would for EXPECTED to be the top candidate, then press TAB.
SINCE is when the prefix was finished.  Give up after half a second and type it."
  (let ((top (with-current-buffer b-buf (b-top-candidate))))
    (cond
     ((and top (string-prefix-p expected (substring-no-properties top)))
      (b-ev "W" (- (float-time) since))
      (push `(check ,expected) b-queue)
      (b-inject 'tab (float-time))
      (b-next (+ (float-time) b-interval)))
     ((> (- (float-time) since) 0.5)
      (b-ev "M" expected)
      (let ((typed (with-current-buffer b-buf (b-word-before-point))))
        (setq b-queue (append (string-to-list (string-remove-prefix typed expected)) b-queue)))
      (b-next (float-time)))
     (t (run-at-time 0.005 nil #'b-await expected since (1+ tries))))))

(defun b-start ()
  (switch-to-buffer b-buf)
  (goto-char (point-min))
  (search-forward (getenv "BENCH_ANCHOR"))
  (end-of-line)
  (let ((cpu0 (float-time (get-internal-run-time))) (t0 (float-time)))
    ;; K: the command has run and the screen is redrawn.
    (add-hook 'post-command-hook (lambda () (redisplay t) (b-ev "K") (b-ev "N" (format "%s after %S" this-command (buffer-substring (max (pos-bol) (- (point) 12)) (point))))) 90)
    (setq b-finish
          (lambda ()
            (when (bound-and-true-p fate-lsp-mode)
              (fate-lsp-verify)
              (accept-process-output nil 0.5))
            (with-temp-file (getenv "BENCH_OUT")
              (insert (format "C %.0f\n" (* 100 (/ (- (float-time (get-internal-run-time)) cpu0) (- (float-time) t0)))))
              (dolist (e (reverse b-events)) (insert (format "%s %s\n" (car e) (cdr e)))))
            (with-current-buffer b-buf (write-region nil nil (concat (getenv "BENCH_OUT") ".buf")))
            (with-current-buffer "*Messages*" (write-region nil nil (concat (getenv "BENCH_OUT") ".msg")))
            ;; Skip exit hooks so a run with the user's init does not touch their saved state.
            (let (kill-emacs-hook) (kill-emacs 0))))
    (setq b-queue (b-flatten b-script))
    (b-next (+ (float-time) 0.5))))

(setq b-buf (find-file (getenv "BENCH_FILE")))
(when (and (string-suffix-p ".rs" buffer-file-name) (not (derived-mode-p 'rust-ts-mode 'rust-mode)))
  (rust-ts-mode))
(defvar b-init (and user-init-file t) "Non-nil when running on top of the user's own init.")
(when (and b-init (not (equal b-client "lsp-bridge")) (bound-and-true-p lsp-bridge-mode))
  (lsp-bridge-mode -1))

(defun b-corfu ()
  (require 'corfu)
  (setq corfu-auto t corfu-auto-delay 0 corfu-auto-prefix 1)
  ;; TAB accepts the selected candidate, as RET does by default.
  (keymap-set corfu-map "TAB" #'corfu-insert)
  (keymap-unset corfu-map "RET" t)
  ;; P: the popup was drawn with candidates (all of them come from the LSP capf).
  (advice-add 'corfu--candidates-popup :after (lambda (&rest _) (b-ev "P")))
  (global-corfu-mode 1))

(pcase b-client
  ("eglot"
   (require 'eglot)
   (b-corfu)
   (apply #'eglot (eglot--guess-contact)))
  ("eglot-booster"                     ; emacs-lsp-booster must be on PATH
   (require 'eglot)
   (require 'eglot-booster)
   (eglot-booster-mode 1)
   (b-corfu)
   (apply #'eglot (eglot--guess-contact)))
  ((or "lsp-mode" "lsp-mode-booster")  ; the latter needs LSP_USE_PLISTS=true as well
   (add-to-list 'load-path (expand-file-name "clients" (locate-dominating-file (locate-library "lsp-mode") "clients")))
   (require 'lsp-mode)
   (require 'lsp-completion)
   (require 'lsp-rust)
   ;; What a package install would autoload.
   (dolist (part '(lsp-lens lsp-modeline lsp-headerline lsp-diagnostics lsp-semantic-tokens yasnippet))
     (require part))
   (setq lsp-auto-guess-root t lsp-completion-provider :none lsp-warn-no-matched-clients nil
         lsp-enable-suggest-server-download nil lsp-session-file (make-temp-file "lsp-session"))
   (when (equal b-client "lsp-mode-booster")
     ;; From emacs-lsp-booster's README.
     (advice-add 'json-parse-buffer :around
                 (lambda (old-fn &rest args)
                   (or (when (equal (following-char) ?#)
                         (let ((bytecode (read (current-buffer))))
                           (when (byte-code-function-p bytecode) (funcall bytecode))))
                       (apply old-fn args))))
     (advice-add 'lsp-resolve-final-command :around
                 (lambda (old-fn cmd &optional test?)
                   (let ((result (funcall old-fn cmd test?)))
                     (if (and (not test?) (bound-and-true-p lsp-use-plists))
                         (cons "emacs-lsp-booster" result)
                       result)))))
   (b-corfu)
   (lsp))
  ("lsp-proxy"
   (add-to-list 'load-path (getenv "LSP_PROXY_DIR"))
   (require 'lsp-proxy)
   (setq lsp-proxy-user-languages-config (make-temp-file "empty" nil ".toml")
         lsp-proxy-server-path (expand-file-name "target/release/emacs-lsp-proxy" (getenv "LSP_PROXY_DIR")))
   (b-corfu)
   (lsp-proxy-mode 1))
  ;; The baseline: the same popup, filled from the buffer's words, no server.
  ("words"
   (b-corfu)
   ;; Collected once: scanning the buffer on every key would be the cost measured.
   (let ((words (delete-dups (split-string (buffer-string) "[^[:alnum:]_]+" t))))
     (add-hook 'completion-at-point-functions
               (lambda ()
                 (when-let* ((b (bounds-of-thing-at-point 'symbol)))
                   (list (car b) (cdr b) words)))
               nil t)))
  ("fate"
   (add-to-list 'load-path (getenv "FATE_DIR"))
   (require 'fate-lsp-mode)
   (setq fate-lsp-server-path (expand-file-name "target/release/fate-lsp" (getenv "FATE_DIR")))
   (b-corfu)
   (fate-lsp-mode 1))
  ("lsp-bridge"
   (unless (featurep 'lsp-bridge)       ; with the user's init, use their own setup
     (add-to-list 'load-path (getenv "LSP_BRIDGE_DIR"))
     (add-to-list 'load-path (expand-file-name "acm" (getenv "LSP_BRIDGE_DIR")))
     (require 'lsp-bridge)
     (setq lsp-bridge-python-command (getenv "LSP_BRIDGE_PYTHON")))
   (define-key acm-mode-map (kbd "RET") nil)
   (define-key acm-mode-map "\r" nil)
   ;; P: menu drawn and it contains LSP candidates.  Q: menu drawn with only non-LSP ones.
   (advice-add 'acm-menu-render :after
               (lambda (&rest _)
                 (b-ev (if (cl-some (lambda (c) (equal (plist-get c :backend) "lsp")) acm-menu-candidates)
                           "P" "Q"))))
   (lsp-bridge-mode 1)
   (lsp-bridge-start-process)
   (letrec ((open (lambda (n)
                    (if (lsp-bridge-process-live-p)
                        (with-current-buffer b-buf (lsp-bridge-call-file-api "update_file" (buffer-name)))
                      (when (< n 200) (run-with-timer 0.1 nil open (1+ n)))))))
     (funcall open 0))))

(run-with-timer (string-to-number (getenv "BENCH_DELAY")) nil #'b-start)
