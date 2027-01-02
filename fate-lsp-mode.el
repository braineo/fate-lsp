;;; fate-lsp-mode.el --- LSP client that never blocks typing  -*- lexical-binding: t -*-

;; Package-Requires: ((emacs "31.1") (posframe "1.4.0"))
;; Version: 0.4.0
;; SPDX-License-Identifier: GPL-3.0-or-later

;; This program is free software: you can redistribute it and/or modify it
;; under the terms of the GNU General Public License as published by the
;; Free Software Foundation, either version 3 of the License, or (at your
;; option) any later version.  It is distributed WITHOUT ANY WARRANTY; see
;; the file LICENSE.

;;; Commentary:

;; A thin client for the `fate-lsp' core.  Emacs only reports buffer events
;; and renders the results; it never waits for a language server.
;;
;;   (add-hook 'rust-ts-mode-hook #'fate-lsp-mode)
;;
;; Everything goes through the standard Emacs interfaces: completion through
;; `completion-at-point-functions', hover and signatures through ElDoc,
;; navigation through Xref, symbols through Imenu, diagnostics through
;; Flycheck when it is loaded and Flymake otherwise.
;;
;; Commands: `fate-lsp-rename', `fate-lsp-format-buffer',
;; `fate-lsp-format-region', `fate-lsp-code-actions',
;; `fate-lsp-find-implementation', `fate-lsp-find-type-definition',
;; `fate-lsp-find-declaration', `fate-lsp-inlay-hints-mode',
;; `fate-lsp-highlight-mode', `fate-lsp-code-lens-mode',
;; `fate-lsp-fold-toggle', `fate-lsp-expand-selection',
;; `fate-lsp-open-link', `fate-lsp-rename-file'.  Set `fate-lsp-format-on-save' to format when
;; saving.
;; `M-x fate-lsp-describe' shows which server provides which feature for the
;; current buffer.
;;
;; Typing never waits for a server.  Commands that must return a value to
;; Emacs (Xref, Imenu, the code action menu) wait for their answer, at most
;; `fate-lsp-sync-timeout' seconds, and C-g interrupts them.

;;; Code:

(require 'cl-lib)
(require 'flymake)
(require 'transient)
(require 'xref)

(defgroup fate-lsp nil "LSP client that never blocks typing." :group 'tools)

(define-obsolete-variable-alias 'fate-lsp-server-path 'fate-lsp-program "0.4.0")
(defcustom fate-lsp-program nil
  "The fate-lsp core executable, or nil to find it.
With nil, the prebuilt core of `fate-lsp-program-version' in the package
directory is used (see `fate-lsp-download-program'), else a Cargo release
build there; when there is neither, you are asked whether to download."
  :type '(choice (const nil) file))

(define-obsolete-variable-alias 'fate-lsp-server-version 'fate-lsp-program-version "0.4.0")
(defconst fate-lsp-program-version "0.4.0"
  "Release whose prebuilt core this Lisp talks to.")

(define-obsolete-variable-alias 'fate-lsp-server-url 'fate-lsp-program-url "0.4.0")
(defcustom fate-lsp-program-url "https://github.com/braineo/fate-lsp/releases/download"
  "Where the releases of the prebuilt core are."
  :type 'string)

(defconst fate-lsp--directory
  (file-name-directory (or load-file-name buffer-file-name))
  "The directory of the package.")

(defcustom fate-lsp-config-file nil
  "User languages.toml merged into the built-in servers and languages, or nil.
An entry of the same name changes only the keys it gives."
  :type '(choice (const nil) file))

(defcustom fate-lsp-completion-commands
  '(self-insert-command delete-backward-char backward-delete-char-untabify)
  "Commands after which completions are requested."
  :type '(repeat symbol))

(defcustom fate-lsp-commit-characters t
  "Whether a server's commit characters accept the chosen candidate.
With Corfu's popup open and a candidate chosen in it,
typing one of that candidate's commit characters (often `.', `(' or `;')
inserts the candidate and then the character, as in VS Code."
  :type 'boolean)

(defcustom fate-lsp-completion-replace nil
  "Whether a candidate replaces the rest of the word after point.
Nil inserts it before that text, which is VS Code's default."
  :type 'boolean)

(defcustom fate-lsp-diagnostics-frontend 'auto
  "Where diagnostics are shown.
`auto' means Flycheck when it is loaded, Flymake otherwise."
  :type '(choice (const auto) (const flycheck) (const flymake)))

(defcustom fate-lsp-sync-timeout 5
  "Seconds an explicit command such as `xref-find-definitions' waits for servers.
References are not waited for: they are shown when they arrive."
  :type 'number)

(defcustom fate-lsp-formatters nil
  "Which server formats buffers of a major mode, when several can.
An alist of (MAJOR-MODE . SERVER-NAME); a mode also stands for the modes
derived from it.  `fate-lsp-format-buffer' asks the first time and saves
the answer here: with Customize for all projects, or in the project's
.dir-locals.el.  `fate-lsp-choose-formatter' changes it."
  :type '(alist :key-type symbol :value-type string)
  :safe (lambda (value)
          (and (listp value)
               (cl-every (lambda (entry)
                           (and (consp entry) (symbolp (car entry)) (stringp (cdr entry))))
                         value))))

(defcustom fate-lsp-roots nil
  "Directories that are project roots for every server, for when the
default rule picks the wrong one.  Paths are relative to the repository
root (the directory holding .git); set this in the repository's
.dir-locals.el.  `fate-lsp-describe' shows each server's root and what
chose it.  Read when a buffer is opened."
  :type '(repeat string)
  :safe (lambda (value) (and (listp value) (cl-every #'stringp value))))

(defcustom fate-lsp-server-roots nil
  "Project roots for single servers: an alist of (SERVER-NAME . DIRECTORY).
Like `fate-lsp-roots', and wins over it for the server it names."
  :type '(alist :key-type string :value-type string)
  :safe (lambda (value)
          (and (listp value)
               (cl-every (lambda (entry) (and (consp entry) (stringp (car entry)) (stringp (cdr entry))))
                         value))))

(defcustom fate-lsp-format-on-save nil
  "Non-nil means format the buffer before each save."
  :type 'boolean)

(defcustom fate-lsp-format-on-save-timeout 0.75
  "Seconds a save waits for the formatter before saving unformatted."
  :type 'number)

(defcustom fate-lsp-format-on-type nil
  "Non-nil means a server may correct the text around what was just typed.
It is asked after the characters it names, often `}', `;' or a newline,
as with `editor.formatOnType' of VS Code.  Typing does not wait for it,
and an answer that comes after another key is dropped."
  :type 'boolean)

(defcustom fate-lsp-code-actions-on-save nil
  "Kinds of code action run before each save, in this order, then the format.
For example (\"source.organizeImports\" \"source.fixAll\"), as
`editor.codeActionsOnSave' of VS Code.  Each waits as long as
`fate-lsp-format-on-save-timeout' at most."
  :type '(repeat string)
  :safe (lambda (value) (and (listp value) (cl-every #'stringp value))))

(defcustom fate-lsp-quick-fix-hint t
  "Non-nil means mark the line of point in the fringe when it has a quick fix.
Servers are asked only where a diagnostic is on the line, when Emacs is idle."
  :type 'boolean)

(defface fate-lsp-quick-fix '((t :inherit warning))
  "Face for the mark of a line that has a quick fix.")

(defface fate-lsp-highlight '((t :inherit lazy-highlight))
  "Face for other occurrences of the symbol at point.")

(defface fate-lsp-inlay-hint '((t :inherit shadow :height 0.9))
  "Face for inlay hints.")

(defvar fate-lsp-completion-ready-hook '(fate-lsp--refresh-popup)
  "Run in the buffer when fresh completion candidates have arrived.
`completion-at-point-functions' has no way to say that candidates came
late, so a popup that shows them as they arrive has to be told here.")

(defvar fate-lsp--process nil)
(defvar fate-lsp--pending "" "Output received from the core that does not yet end in a newline.")
(defvar fate-lsp--buffers (make-hash-table :test #'equal) "Path -> managed buffer.")
(defvar fate-lsp--progress nil "Alist of (SERVER . TEXT) for work in progress.")
(defvar fate-lsp--status nil
  "Alist of (SERVER LEVEL TEXT): what servers say about their own state.
LEVEL is 1 for an error, 2 for a warning; a server that is fine is absent.")

(defvar compilation-environment)
(defvar corfu--index)
(defvar corfu--candidates)
(declare-function corfu-insert "ext:corfu")
(defvar fate-lsp-mode)
(defvar fate-lsp-inlay-hints-mode)
(defvar fate-lsp-code-lens-mode)
(defvar fate-lsp--lens-state)
(defvar fate-lsp-semantic-tokens-mode)
(defvar fate-lsp--tokens)
(defvar fate-lsp-diagnostics-delay)
(defvar fate-lsp-highlight-mode)
(defvar imenu-create-index-function)
(defvar markdown-ts-hide-markup)
(declare-function markdown-ts-view-mode "markdown-ts-mode")
(defvar flycheck-checker)
(declare-function corfu-quit "ext:corfu")
(declare-function tempel-insert "ext:tempel")
(declare-function modify-dir-local-variable "files-x")
(declare-function flycheck-mode "ext:flycheck")
(declare-function flycheck-buffer "ext:flycheck")
(declare-function flycheck-add-mode "ext:flycheck")
(declare-function flycheck-error-new-at-pos "ext:flycheck")
(declare-function flycheck-define-generic-checker "ext:flycheck")

(defvar-local fate-lsp--path nil)
(defvar-local fate-lsp--version 0)
(defvar-local fate-lsp--info nil "Last `buffer' message from the core: servers, features, triggers.")
(defvar-local fate-lsp--before nil "(BEG END START-POS END-POS) recorded before a change.")
(defvar-local fate-lsp--changed nil "Non-nil when the buffer changed during the current command.")
(defvar-local fate-lsp--completion-id 0)
(defvar-local fate-lsp--completion nil "(START-MARKER . CANDIDATES) from the latest response.")
(defvar-local fate-lsp--diagnostics nil "Those of all servers.")
(defvar-local fate-lsp--diagnostics-of nil "Alist of (SERVER . DIAGNOSTICS).")
(defvar-local fate-lsp--view nil "The first line in view, as the core knows it.")
(defvar-local fate-lsp--report-fn nil)
(defvar-local fate-lsp--resolved nil "Label -> resolved completion details for the current candidates.")
(defvar-local fate-lsp--resolving nil "Label -> callbacks waiting for its details.")
(defvar fate-lsp--peek-noun nil
  "What the places about to be shown are, when they are for the panel.
Set by asking for definitions or references; a search for symbols and
the lists of calls are not for the panel.")
(declare-function posframe-poshandler-point-bottom-left-corner "ext:posframe")
(declare-function nerd-icons-codicon "ext:nerd-icons")
(declare-function nerd-icons-icon-for-file "ext:nerd-icons")
(declare-function pulse-momentary-highlight-one-line "pulse")
(defvar fate-lsp--accepting nil "Non-nil while a candidate is about to be inserted.")
(defvar-local fate-lsp--symbols nil
  "The server's document symbols, as last answered.")
(defvar-local fate-lsp--symbols-tick nil
  "The `buffer-chars-modified-tick' the symbols were last asked for at.")
(defvar-local fate-lsp--symbols-pending nil
  "Non-nil while the symbols are asked for and not here yet.")
(defvar-local fate-lsp--symbols-waiting nil
  "Functions to call once the symbols asked for are here.")
(defvar-local fate-lsp--imenu-fallback nil)
(defvar-local fate-lsp--inlay-state nil "What the inlay hints on screen were computed for.")
(defvar fate-lsp--request-id 0)
(defvar fate-lsp--callbacks (make-hash-table) "Request id -> function of (VALUE ERROR).")
(defvar fate-lsp--xref-kind "definition")
(defvar fate-lsp--xref-later nil
  "Non-nil while a fetcher of Xref may throw what it would have waited for.")
(defvar-local fate-lsp--references nil
  "The id of the request for references that is to be shown once answered.")
(defvar fate-lsp--inlay-epoch 0 "Bumped when a server says its hints are out of date.")
(defvar fate-lsp--idle-timer nil)
(defvar-local fate-lsp--highlight-tick nil)

;;;; Transport

(defun fate-lsp--send (&rest message)
  "Send MESSAGE, a plist, to the core.  Never waits for an answer."
  (fate-lsp--ensure)
  (process-send-string fate-lsp--process (concat (json-serialize message) "\n")))

;;; The core program

(defun fate-lsp--program-asset ()
  "Return the name of the prebuilt core for this system, as released."
  (let ((arch (pcase (car (split-string system-configuration "-"))
                ("amd64" "x86_64") ("arm64" "aarch64") (arch arch)))
        (os (pcase system-type ('darwin "macos") ('gnu/linux "linux"))))
    (unless (and os (member arch '("x86_64" "aarch64")))
      (user-error "No prebuilt fate-lsp core for %s; run cargo build --release in %s"
                  system-configuration fate-lsp--directory))
    (format "fate-lsp-%s-%s" arch os)))

(defun fate-lsp--program-file ()
  "Return where the prebuilt core of this version is kept.
The version is in the name, so that after an update of the package the
core of the release before is not taken for the right one."
  (expand-file-name (concat "fate-lsp-core-" fate-lsp-program-version) fate-lsp--directory))

(defvar fate-lsp--extensions 'unasked
  "The file name extensions a server is configured for, once asked for.")

;;;###autoload
(defun fate-lsp-download-program ()
  "Download the prebuilt core of `fate-lsp-program-version' into the package.
It is checked against the checksum published with it.  Return its file."
  (interactive)
  (require 'url)
  (let* ((url (format "%s/v%s/%s" fate-lsp-program-url fate-lsp-program-version (fate-lsp--program-asset)))
         (file (fate-lsp--program-file))
         (temp (make-temp-file "fate-lsp-core")))
    (unwind-protect
        (progn
          (message "Downloading %s..." url)
          (url-copy-file (concat url ".sha256") temp t)
          (let ((sum (car (split-string (with-temp-buffer
                                          (insert-file-contents temp)
                                          (buffer-string))))))
            (url-copy-file url temp t)
            (unless (equal sum (with-temp-buffer
                                 (set-buffer-multibyte nil)
                                 (insert-file-contents-literally temp)
                                 (secure-hash 'sha256 (current-buffer))))
              (error "The fate-lsp core downloaded does not match its checksum"))
            (set-file-modes temp #o755)
            (rename-file temp file t)
            (setq fate-lsp--extensions 'unasked)
            (message "Installed %s" file)))
      (when (file-exists-p temp) (delete-file temp)))
    file))

;;;###autoload
(define-obsolete-function-alias 'fate-lsp-download-server #'fate-lsp-download-program "0.4.0")

(defvar fate-lsp--download-declined nil
  "Non-nil once the offer to download the core was turned down, to ask once.")

(defun fate-lsp--program ()
  "Return the core executable to start, offering to download it if missing."
  (or fate-lsp-program
      (seq-find #'file-executable-p
                (list (fate-lsp--program-file)
                      (expand-file-name "target/release/fate-lsp" fate-lsp--directory)))
      (if (and (not noninteractive)
               (not fate-lsp--download-declined)
               (or (yes-or-no-p "Download the prebuilt fate-lsp core? ")
                   (not (setq fate-lsp--download-declined t))))
          (fate-lsp-download-program)
        (user-error "No fate-lsp core: run M-x fate-lsp-download-program, or cargo build --release in %s"
                    fate-lsp--directory))))

(defun fate-lsp--config-arguments ()
  "Return the arguments that give the core the user's configuration."
  (when fate-lsp-config-file
    (list "--config" (expand-file-name fate-lsp-config-file))))

(defun fate-lsp--extensions ()
  "Return the file name extensions a server is configured for.
The core is asked once, until `fate-lsp-restart'.  When it cannot answer,
say why and return nil: files must still open."
  (when (eq fate-lsp--extensions 'unasked)
    (setq fate-lsp--extensions nil)
    (condition-case err
        (with-temp-buffer
          (setq default-directory fate-lsp--directory)
          (let ((status (apply #'call-process (fate-lsp--program) nil t nil
                               "--extensions" (fate-lsp--config-arguments))))
            (unless (eq status 0)
              (error "%s" (string-trim (buffer-string))))
            (setq fate-lsp--extensions (split-string (buffer-string)))))
      (error (message "fate-lsp: not turned on by itself: %s" (error-message-string err)))))
  fate-lsp--extensions)

(defun fate-lsp--ensure ()
  "Start the core if it is not running and reopen every managed buffer."
  (unless (process-live-p fate-lsp--process)
    (setq fate-lsp--pending "" fate-lsp--progress nil fate-lsp--status nil)
    (setq fate-lsp--process
          (make-process
           :name "fate-lsp" :noquery t :connection-type 'pipe :coding 'utf-8-unix
           :command `(,(fate-lsp--program)
                      ,@(fate-lsp--config-arguments)
                      ;; Servers are only told we take snippets if we can expand them.
                      ,@(when (or (featurep 'tempel) (locate-library "tempel"))
                          '("--snippets")))
           :stderr (get-buffer-create " *fate-lsp stderr*")
           :filter #'fate-lsp--filter
           :sentinel (lambda (_ event) (message "fate-lsp core: %s" (string-trim event)))))
    ;; Loaded while nothing is typed: the first snippet accepted would
    ;; otherwise wait for the library (some 70 ms).
    (run-with-idle-timer 1 nil #'require 'tempel nil t)
    (maphash (lambda (_ buffer)
               (when (buffer-live-p buffer)
                 (with-current-buffer buffer (fate-lsp--open))))
             fate-lsp--buffers)))

(defun fate-lsp--filter (_process chunk)
  (setq fate-lsp--pending (concat fate-lsp--pending chunk))
  (let ((start 0) end lines)
    (while (setq end (string-search "\n" fate-lsp--pending start))
      (push (substring fate-lsp--pending start end) lines)
      (setq start (1+ end)))
    (setq fate-lsp--pending (substring fate-lsp--pending start))
    (dolist (line (nreverse lines))
      (condition-case err
          (fate-lsp--dispatch
           (json-parse-string line :object-type 'plist :array-type 'list
                              :null-object nil :false-object nil))
        (error (message "fate-lsp: %S while handling %s" err (truncate-string-to-width line 120)))))))

(defun fate-lsp--request (kind callback &rest keys)
  "Ask the core for KIND about the current buffer; return the request id.
CALLBACK is called in this buffer with (VALUE ERROR) when the answer
arrives.  KEYS are :start, :end (positions from `fate-lsp--pos') and
:args (a plist)."
  (let ((id (cl-incf fate-lsp--request-id))
        (buffer (current-buffer)))
    (puthash id (lambda (value error)
                  (when (buffer-live-p buffer)
                    (with-current-buffer buffer (funcall callback value error))))
             fate-lsp--callbacks)
    (apply #'fate-lsp--send :m "request" :id id :path fate-lsp--path
           :version fate-lsp--version :kind kind keys)
    id))

(defun fate-lsp--request-sync (kind &rest keys)
  "Like `fate-lsp--request' but wait for and return the value.
For commands the user invoked and is waiting on; never for typing."
  (let* (done value failure
         (id (apply #'fate-lsp--request kind
                    (lambda (v e) (setq done t value v failure e)) keys)))
    ;; Also on C-g: a late answer must not find the callback.
    (unwind-protect
        (with-timeout (fate-lsp-sync-timeout
                       (user-error "fate-lsp: no answer to %s after %ss" kind fate-lsp-sync-timeout))
          (while (not done) (accept-process-output fate-lsp--process 0.05)))
      (remhash id fate-lsp--callbacks))
    (when failure (user-error "fate-lsp: %s" failure))
    value))

(defun fate-lsp--feature-p (feature)
  (member feature (plist-get fate-lsp--info :features)))

(defun fate-lsp--dispatch (msg)
  (let ((buffer (gethash (plist-get msg :path) fate-lsp--buffers)))
    (pcase (plist-get msg :m)
      ("result"
       (when-let* ((id (plist-get msg :id))
                   (callback (gethash id fate-lsp--callbacks)))
         (remhash id fate-lsp--callbacks)
         (funcall callback (plist-get msg :value) (plist-get msg :error))))
      ("apply-edit"
       (let ((ok (condition-case err
                     (fate-lsp--apply-edit (plist-get msg :edit))
                   (error (message "fate-lsp: could not apply %s: %s" (plist-get msg :label)
                                   (error-message-string err))
                          nil))))
         (fate-lsp--send :m "applied" :id (plist-get msg :id) :ok (if ok t :false))))
      ("refresh"
       (cl-incf fate-lsp--inlay-epoch)
       ;; The idle timer has already run if nobody is typing: an idle Emacs
       ;; would keep showing the old hints until the next key.
       (run-at-time 0 nil #'fate-lsp--idle))
      ("progress"
       (setq fate-lsp--progress (mapcar (lambda (s) (cons (car s) (cadr s))) (plist-get msg :servers)))
       ;; Only the mode lines that show it.
       (maphash (lambda (_path buffer)
                  (when (get-buffer-window buffer t)
                    (with-current-buffer buffer (force-mode-line-update))))
                fate-lsp--buffers))
      ("message"
       (message "fate-lsp: %s" (plist-get msg :text)))
      ;; The things a server adapter can ask of an editor.
      ("status"
       (let ((server (plist-get msg :server)) (level (plist-get msg :level)) (text (plist-get msg :text)))
         (setf (alist-get server fate-lsp--status nil 'remove #'equal)
               (and (< level 3) (list level text)))
         (when (and (< level 3) (not (string-empty-p text)))
           (message "fate-lsp: %s: %s" server text))
         (force-mode-line-update t)))
      ("show-text"
       (fate-lsp--show-text (plist-get msg :title) (plist-get msg :text) (plist-get msg :language)))
      ("open-url"
       (let ((url (plist-get msg :url)))
         ;; A server names the page; only a page is opened.
         (if (string-match-p "\\`\\(https?\\|file\\)://" url)
             (browse-url url)
           (message "fate-lsp: not opening %s" url))))
      ("run"
       (require 'compile)
       (let ((default-directory (file-name-as-directory (plist-get msg :cwd)))
             (compilation-environment
              (append (mapcar (lambda (pair) (format "%s=%s" (elt pair 0) (elt pair 1))) (plist-get msg :env))
                      compilation-environment)))
         (compile (mapconcat #'shell-quote-argument (plist-get msg :command) " "))))
      ("ask"
       ;; A prompt cannot be read from inside the process filter.
       (run-at-time 0 nil (if (eq (plist-get msg :unprompted) t) #'fate-lsp--ask-at-pause #'fate-lsp--ask)
                    (plist-get msg :id) (plist-get msg :question)
                    (append (plist-get msg :choices) nil)))
      ("goto"
       (let ((places (append (plist-get msg :places) nil)))
         (cond ((null places) (message "fate-lsp: nowhere to go"))
               ;; A server wants it seen, not the user taken there.
               ((not (plist-get msg :focus))
                (save-selected-window
                  (xref-pop-to-location (car (fate-lsp--xrefs places)) 'window)))
               ((cdr places) (xref-show-xrefs (lambda () (fate-lsp--xrefs places)) nil))
               (t (xref-push-marker-stack)
                  (xref-pop-to-location (car (fate-lsp--xrefs places)))))))
      ((guard (not (buffer-live-p buffer))))
      ("buffer"
       (with-current-buffer buffer
         (setq fate-lsp--info msg)
         ;; A server that has just started may have tokens to give.  Only
         ;; then: this message also comes while typing, and after an edit
         ;; the tokens are asked for when Emacs is idle.
         (unless fate-lsp--tokens (fate-lsp--tokens-refresh))
         (unless fate-lsp--lens-state (fate-lsp--lens-refresh))
         (fate-lsp--define-commands)
         (force-mode-line-update)))
      ("completion"
       (with-current-buffer buffer (fate-lsp--completion-arrived msg)))
      ("diagnostics"
       (with-current-buffer buffer
         (let* ((lines (plist-get msg :lines))
                (there (lambda (d) (<= (car lines) (car (plist-get d :start)) (1- (cadr lines))))))
           (pcase-dolist (`(,server ,items) (plist-get msg :changed))
             (cl-symbol-macrolet ((old (alist-get server fate-lsp--diagnostics-of nil 'remove #'equal)))
               (setf old (if lines (append items (cl-remove-if there old)) items))))
           (setq fate-lsp--diagnostics (apply #'append (mapcar #'cdr fate-lsp--diagnostics-of)))
           (fate-lsp--diagnostics-arrived lines))))
      ("describe"
       (with-current-buffer (get-buffer-create "*fate-lsp*")
         (let ((inhibit-read-only t))
           (erase-buffer)
           (insert (plist-get msg :text))
           (special-mode)
           (fate-lsp--describe-dress))
         (goto-char (point-min))
         (display-buffer (current-buffer)))))))

;;;; Positions: (line . UTF-8 byte column), which costs Emacs no conversion work

(defun fate-lsp--pos (pos)
  "Return POS as a [LINE BYTE-COLUMN] vector."
  (save-excursion
    (save-restriction
      (widen)
      (goto-char pos)
      (vector (1- (line-number-at-pos nil t))
              (- (position-bytes pos) (position-bytes (line-beginning-position)))))))

(defvar-local fate-lsp--near nil
  "The line `fate-lsp--point' found last, as (TICK LINE POSITION).
It is right for as long as the text has that `buffer-chars-modified-tick'.")

(defun fate-lsp--point (pos)
  "Return the buffer position of POS, a (LINE BYTE-COLUMN) list.
The result is clamped to that line."
  (save-excursion
    (save-restriction
      (widen)
      ;; Places come in lists, mostly in order.  Counting the lines from the
      ;; top for each takes milliseconds far down a large file, and seconds
      ;; for the diagnostics of one.
      (let ((line (car pos)) (tick (buffer-chars-modified-tick)) (from 0))
        (goto-char (point-min))
        (pcase fate-lsp--near
          (`(,(pred (eql tick)) ,near ,position)
           (when (< (abs (- line near)) line)
             (goto-char position)
             (setq from near))))
        ;; The end of the text is not the line asked for.
        (when (and (zerop (forward-line (- line from))) (bolp))
          (setq fate-lsp--near (list tick line (point)))))
      (min (or (byte-to-position (+ (position-bytes (point)) (cadr pos))) (point-max))
           (line-end-position)))))

;;;; Document sync

(defun fate-lsp--open ()
  "Send the whole buffer.
Also the recovery path whenever an edit cannot be described incrementally."
  (setq fate-lsp--version 0 fate-lsp--before nil fate-lsp--completion nil
        fate-lsp--view nil
        fate-lsp--diagnostics-of nil)   ; the core starts afresh with these
  (let* ((base (or (locate-dominating-file default-directory ".git") default-directory))
         (absolute (lambda (dir) (directory-file-name (file-local-name (expand-file-name dir base))))))
    (apply #'fate-lsp--send :m "open" :path fate-lsp--path
           :text (save-restriction (widen) (buffer-substring-no-properties (point-min) (point-max)))
           ;; Diagnostics that would not be shown yet are not sent either.
           :hold (max 0 (round (* 1000 fate-lsp-diagnostics-delay)))
           (append
            (when fate-lsp-roots
              (list :roots (vconcat (mapcar absolute fate-lsp-roots))))
            (when fate-lsp-server-roots
              (list :server-roots (mapcan (lambda (entry)
                                            (list (intern (concat ":" (car entry))) (funcall absolute (cdr entry))))
                                          fate-lsp-server-roots)))))))

(defun fate-lsp--before-change (beg end)
  (setq fate-lsp--before (list beg end (fate-lsp--pos beg) (fate-lsp--pos end))))

(defun fate-lsp--references-forget ()
  "Take back the question for references, if there is one."
  (when fate-lsp--references
    (remhash fate-lsp--references fate-lsp--callbacks)
    (setq fate-lsp--references nil)))

(defun fate-lsp--after-change (beg end old-length)
  (setq fate-lsp--changed t)
  ;; The core ends it too, but the answer may already be on its way.
  (fate-lsp--references-forget)
  (pcase fate-lsp--before
    ;; The usual case: the change is exactly the region announced beforehand.
    ((and `(,b ,e ,start ,stop) (guard (and (= b beg) (= (- e b) old-length))))
     (fate-lsp--send :m "change" :path fate-lsp--path
                     :version (cl-incf fate-lsp--version)
                     :start start :end stop
                     :text (buffer-substring-no-properties beg end)))
    ;; Anything else (commands that announce a wider region, missing
    ;; announcements): resend everything rather than risk drifting apart.
    (_ (fate-lsp--open)))
  (setq fate-lsp--before nil))

;;;; Completion

(defconst fate-lsp--kinds
  [nil text method function constructor field variable class interface module
       property unit value enum keyword snippet color file reference folder
       enum-member constant struct event operator type-parameter])

(defun fate-lsp--post-command ()
  ;; Another candidate may be highlighted now.
  (when completion-in-region-mode (fate-lsp--prefetch-soon))
  (when (eq this-command 'keyboard-quit) (fate-lsp--references-forget))
  (when fate-lsp--changed
    (setq fate-lsp--changed nil)
    (when fate-lsp-format-on-type (fate-lsp--format-typed))
    (if (and (memq this-command fate-lsp-completion-commands)
             (member "completion" (plist-get fate-lsp--info :features))
             (let ((char (char-before)))
               (and char (or (string-match-p "[[:alnum:]_]" (string char))
                             (member (string char) (plist-get fate-lsp--info :triggers))))))
        (fate-lsp--send :m "complete" :path fate-lsp--path :version fate-lsp--version
                        :pos (fate-lsp--pos (point))
                        :id (cl-incf fate-lsp--completion-id))
      (setq fate-lsp--completion nil))))

(defun fate-lsp--completion-arrived (msg)
  ;; Answers to an older request or an older text are dropped.
  (when (and (= (plist-get msg :id) fate-lsp--completion-id)
             (= (plist-get msg :version) fate-lsp--version))
    (setq fate-lsp--resolved nil
          fate-lsp--completion
          (cons (copy-marker (fate-lsp--point (plist-get msg :start)))
                (mapcar (lambda (item)
                          (propertize (plist-get item :label) 'fate-lsp-item item))
                        (plist-get msg :items))))
    (when (eq (current-buffer) (window-buffer))
      (run-hooks 'fate-lsp-completion-ready-hook))))

;; The core has already matched and ranked the candidates.  Until its answer
;; to the next keystroke arrives, the old list is narrowed here with the same
;; rule (a subsequence starting on the first character), keeping its order.
(defun fate-lsp--flex-all (string table pred _point)
  (let ((completion-regexp-list
         (list (concat "\\`" (mapconcat (lambda (c) (regexp-quote (string c))) string ".*"))))
        (completion-ignore-case t))
    (all-completions "" table pred)))

(defun fate-lsp--flex-try (string table pred point)
  (and (fate-lsp--flex-all string table pred point) (cons string point)))

(add-to-list 'completion-styles-alist
             '(fate-lsp-flex fate-lsp--flex-try fate-lsp--flex-all
                             "Candidates matched and ranked by the fate-lsp core."))
(add-to-list 'completion-category-defaults '(fate-lsp (styles fate-lsp-flex)))

(defun fate-lsp--resolve (candidate &optional callback)
  "Fetch documentation and extra edits for CANDIDATE.
With CALLBACK, call it with the details when they arrive.  Without, wait
for them briefly, giving up as soon as the user types."
  (let* ((label (substring-no-properties candidate))
         (cached (assoc label fate-lsp--resolved)))
    (cond
     ((and cached callback) (funcall callback (cdr cached)))
     (cached (cdr cached))
     (t
      ;; Asked once: whoever else wants the answer meanwhile waits for it.
      (if-let* ((waiting (assoc label fate-lsp--resolving)))
          (when callback (push callback (cdr waiting)))
        (push (list label callback) fate-lsp--resolving)
        (fate-lsp--request "completion-item-resolve"
                           (lambda (value _error)
                             (push (cons label value) fate-lsp--resolved)
                             (let ((waiting (assoc label fate-lsp--resolving)))
                               (setq fate-lsp--resolving (delq waiting fate-lsp--resolving))
                               (dolist (callback (cdr waiting))
                                 (when callback (funcall callback value)))))
                           :args (list :label label)))
      (unless callback
        (while-no-input
          (with-timeout (0.3)
            (while (not (assoc label fate-lsp--resolved))
              (accept-process-output fate-lsp--process 0.02))))
        (cdr (assoc label fate-lsp--resolved)))))))

(defun fate-lsp--doc-buffer (candidate)
  (when-let* ((doc (plist-get (fate-lsp--resolve candidate) :doc))
              ((not (string-empty-p doc))))
    (with-current-buffer (get-buffer-create " *fate-lsp doc*")
      (erase-buffer)
      (insert (fate-lsp--render-markdown doc))
      (current-buffer))))

(defun fate-lsp--snippet-template (snippet indent)
  "Return the Tempel template of SNIPPET, which is in the syntax of LSP.
Its lines after the first begin with INDENT, as the line it goes in does."
  (let ((pos 0) (end (length snippet)) seen)
    (cl-labels
        ((at (regexp) (eq (string-match regexp snippet pos) pos))
         (plain (elements)
           (mapconcat (lambda (e) (cond ((stringp e) e) ((eq (car-safe e) 'p) (cadr e)) (t "")))
                      elements ""))
         (field (number default)
           (let ((name (intern (format "fate-lsp-field-%s" number))))
             (cond ((equal number "0") (list default 'q))
                   ;; A stop met again shows what is typed at the first.
                   ((member number seen) (list name))
                   (t (push number seen) (list (list 'p default name))))))
         (parse (closer)
           (let (out)
             (while (and (< pos end) (not (and closer (eq (aref snippet pos) ?}))))
               (cond
                ((at "\\\\[$}\\]")
                 (push (string (aref snippet (1+ pos))) out)
                 (setq pos (+ pos 2)))
                ((or (at "\\$\\([0-9]+\\)") (at "\\${\\([0-9]+\\)}"))
                 (setq pos (match-end 0))
                 (setq out (nconc (reverse (field (match-string 1 snippet) "")) out)))
                ;; shortcut: a choice is its first option and a stop inside a
                ;; default is plain text; upgrade if servers rely on either.
                ((at "\\${\\([0-9]+\\)|\\([^,|]*\\)[^|]*|}")
                 (setq pos (match-end 0))
                 (setq out (nconc (reverse (field (match-string 1 snippet) (match-string 2 snippet)))
                                  out)))
                ((at "\\${\\([0-9]+\\):")
                 (let ((number (match-string 1 snippet)))
                   (setq pos (match-end 0))
                   (let ((default (plain (parse t))))
                     (setq pos (min end (1+ pos)))
                     (setq out (nconc (reverse (field number default)) out)))))
                ;; Variables (the selected text, the file name) are not filled in.
                ((at "\\${[A-Za-z_][A-Za-z_0-9]*:")
                 (setq pos (match-end 0))
                 (push (plain (parse t)) out)
                 (setq pos (min end (1+ pos))))
                ((or (at "\\${[A-Za-z_][A-Za-z_0-9]*}") (at "\\$[A-Za-z_][A-Za-z_0-9]*"))
                 (setq pos (match-end 0)))
                (t
                 (push (if (eq (aref snippet pos) ?\n) (concat "\n" indent) (string (aref snippet pos)))
                       out)
                 (setq pos (1+ pos)))))
             (nreverse out))))
      ;; Runs of text as one string each.
      (let (template)
        (dolist (element (parse nil))
          (if (and (stringp element) (stringp (car template)))
              (setcar template (concat (car template) element))
            (push element template)))
        (nreverse (delete "" template))))))

(defun fate-lsp--completion-exit (candidate status)
  (when (memq status '(finished exact))
    (let* ((item (get-text-property 0 'fate-lsp-item candidate))
           (insert (plist-get item :insert))
           (from (plist-get item :from))
           (line (line-number-at-pos nil t)))
      ;; What the edit replaces after point goes first: a snippet moves point.
      (delete-char (min (- (pos-eol) (point))
                        (or (plist-get item :tail)
                            (and fate-lsp-completion-replace (plist-get item :after))
                            0)))
      (when (or insert from)
        (delete-region (- (point) (length candidate)) (point))
        ;; The server's edit starts before the word the user typed.
        (when from (delete-region (fate-lsp--point from) (point)))
        (if (and (plist-get item :snippet) (require 'tempel nil t))
            (tempel-insert (fate-lsp--snippet-template
                            (or insert candidate)
                            (buffer-substring (pos-bol) (save-excursion (back-to-indentation) (point)))))
          (insert (or insert candidate))))
      ;; Auto-imports and the like arrive after the fact, as in VS Code.
      ;; ponytail: only edits above the completion line are applied; they
      ;; cannot collide with what the user types meanwhile.
      (fate-lsp--resolve
       candidate
       (lambda (details)
         (when-let* ((edits (cl-remove-if-not
                             (lambda (e) (< (car (plist-get e :end)) (1- line)))
                             (plist-get details :edits))))
           (fate-lsp--apply-text-edits edits)))))))

(defun fate-lsp-completion-at-point ()
  "Offer the candidates already received.  Never asks the server, so never blocks."
  (pcase fate-lsp--completion
    ((and `(,start . ,candidates)
          (guard (and candidates
                      (<= start (point))
                      (string-match-p "\\`[[:alnum:]_]*\\'"
                                      (buffer-substring-no-properties start (point))))))
     (list (marker-position start) (point)
           (lambda (string pred action)
             (if (eq action 'metadata)
                 '(metadata (category . fate-lsp)
                            (display-sort-function . identity)
                            (cycle-sort-function . identity))
               (complete-with-action action candidates string pred)))
           :exclusive 'no
           ;; After a trigger character there is no prefix yet, and the
           ;; candidates are wanted all the same.
           ;; The capf properties named company- are read by Corfu too.
           :company-prefix-length (and (= start (point)) t)
           :annotation-function
           ;; What the server adds to the label, then what kind of thing it is.
           (lambda (c)
             (let* ((item (get-text-property 0 'fate-lsp-item c))
                    (detail (plist-get item :detail))
                    (kind (aref fate-lsp--kinds (min 25 (or (plist-get item :kind) 0)))))
               (concat (and detail (concat " " detail))
                       (and kind (concat "  " (capitalize (string-replace "-" " " (symbol-name kind))))))))
           :company-kind
           (lambda (c)
             (aref fate-lsp--kinds (min 25 (or (plist-get (get-text-property 0 'fate-lsp-item c) :kind) 0))))
           :company-doc-buffer #'fate-lsp--doc-buffer
           :exit-function #'fate-lsp--completion-exit))))

(defun fate-lsp--refresh-popup ()
  "Make Corfu's popup show the candidates that just arrived.
Only after a command that asks for candidates: once the user moves in
the popup, it is left alone."
  (when (and (memq last-command fate-lsp-completion-commands)
             (not fate-lsp--accepting)
             (bound-and-true-p corfu-mode) (bound-and-true-p corfu-auto))
    ;; What Corfu's own timer calls; it has no public name for it, and
    ;; the name changed between Corfu 1 and 2.
    (when-let* ((show (cl-find-if #'fboundp '(corfu-auto--complete-deferred
                                              corfu--auto-complete-deferred))))
      (when completion-in-region-mode (corfu-quit))
      (funcall show)
      (fate-lsp--prefetch-soon))))

(defun fate-lsp--chosen-candidate ()
  "Return the candidate chosen in Corfu's popup, if any."
  (and (bound-and-true-p corfu-mode) completion-in-region-mode
       (>= corfu--index 0)
       (nth corfu--index corfu--candidates)))

(defvar fate-lsp--prefetch-timer nil)

(defun fate-lsp--prefetch (&optional buffer)
  "Ask for the details of the candidate that accepting would insert.
Before its text is there: a server works out the imports a candidate
needs from the text as it was when it offered it, and VS Code asks when
a candidate is highlighted."
  (when-let* (((or (null buffer) (eq buffer (current-buffer))))
              ((bound-and-true-p corfu-mode))
              (completion-in-region-mode)
              (candidate (nth (max 0 corfu--index) corfu--candidates))
              ((get-text-property 0 'fate-lsp-item candidate)))
    (fate-lsp--resolve candidate #'ignore)
    candidate))

(defun fate-lsp--before-accept ()
  "Have the details of the candidate that is about to be inserted.
A snippet makes the text unlike what the server offered the candidate
for, and asked afterwards it no longer says what to import.  So the
answer is waited for, briefly: it is usually here already.
shortcut: a server slower than the wait loses the import, wait on the
core's side instead if that shows."
  (when-let* ((candidate (fate-lsp--prefetch))
              ((plist-get (get-text-property 0 'fate-lsp-item candidate) :snippet))
              (label (substring-no-properties candidate))
              (fate-lsp--accepting t))
    (with-timeout (0.15)
      (while (not (assoc label fate-lsp--resolved))
        (accept-process-output fate-lsp--process 0.01)))))

(defun fate-lsp--prefetch-soon ()
  "Call `fate-lsp--prefetch' once the popup has been still for a moment."
  (when (timerp fate-lsp--prefetch-timer) (cancel-timer fate-lsp--prefetch-timer))
  (setq fate-lsp--prefetch-timer
        (run-with-timer 0.1 nil #'fate-lsp--prefetch (current-buffer))))

(defun fate-lsp--commit ()
  "Accept the chosen candidate when one of its commit characters is typed."
  (when (memq this-command '(corfu-insert corfu-complete)) (fate-lsp--before-accept))
  (when (and fate-lsp-commit-characters
             (eq this-command 'self-insert-command)
             (characterp last-command-event))
    (when-let* ((candidate (fate-lsp--chosen-candidate))
                (commit (plist-get (get-text-property 0 'fate-lsp-item candidate) :commit))
                ((seq-contains-p commit last-command-event)))
      (fate-lsp--before-accept)
      (corfu-insert))))

;;;; Diagnostics

;; Both backends only render what the core last sent; neither asks a server.

(defun fate-lsp--use-flycheck-p ()
  (pcase fate-lsp-diagnostics-frontend
    ('flycheck t)
    ('flymake nil)
    (_ (featurep 'flycheck))))

(defun fate-lsp--map-diagnostics (fn &optional diagnostics)
  "Call FN with (BEG END SEVERITY MESSAGE) for each diagnostic of this buffer.
Or for each of DIAGNOSTICS."
  (mapcar (lambda (d)
            (let* ((beg (fate-lsp--point (plist-get d :start)))
                   (end (max (fate-lsp--point (plist-get d :end))
                             (min (1+ beg) (point-max)))))
              (funcall fn beg end (plist-get d :sev)
                       (if-let* ((src (plist-get d :src)))
                           (format "%s: %s" src (plist-get d :msg))
                         (plist-get d :msg)))))
          (or diagnostics fate-lsp--diagnostics)))

(defun fate-lsp-flymake (report-fn &rest _)
  "Flymake backend for `fate-lsp-mode'."
  (setq fate-lsp--report-fn report-fn)
  (fate-lsp--report-diagnostics))
;; Emacs 31 refuses to run Flymake backends in untrusted buffers.  This one
;; runs nothing: the decision to start a server was `fate-lsp-mode' itself.
(function-put 'fate-lsp-flymake 'flymake-always-safe t)

(defun fate-lsp--flycheck-start (checker callback)
  (funcall callback 'finished
           (fate-lsp--map-diagnostics
            (lambda (beg end sev msg)
              (flycheck-error-new-at-pos
               beg (pcase sev (1 'error) (2 'warning) (_ 'info)) msg
               :end-pos end :checker checker)))))

(with-eval-after-load 'flycheck
  (flycheck-define-generic-checker 'fate-lsp
    "Diagnostics from language servers, delivered by the fate-lsp core."
    :start #'fate-lsp--flycheck-start
    ;; Real modes are added per buffer by `fate-lsp-mode'.
    :modes '(fate-lsp-placeholder-mode)
    :predicate (lambda () fate-lsp-mode)))

(defcustom fate-lsp-diagnostics-delay 0.5
  "Seconds without a key before diagnostics that arrived are shown.
Servers report the half-typed line as an error within moments of each
key.  Shown at once, those errors come and go while you type, and where
they are drawn as lines of their own the text jumps with them.  When you
are not typing, diagnostics are shown as they arrive.  0 shows them at once."
  :type 'number)

(defvar-local fate-lsp--diagnostics-timer nil)

(defvar-local fate-lsp--diagnostics-waiting nil
  "The lines whose diagnostics arrived and are not shown yet, oldest first.
Each is (FIRST END), or `all'.")

(defun fate-lsp--diagnostics-arrived (&optional lines)
  "Show the diagnostics of LINES, (FIRST END), or all, once nobody is typing."
  ;; The core sends many in parts, and first those in view.
  (when (and lines (eq (current-buffer) (window-buffer)))
    (let ((line (1- (line-number-at-pos (window-start) t))))
      (unless (eql line fate-lsp--view)
        (fate-lsp--send :m "view" :path fate-lsp--path :line (setq fate-lsp--view line)))))
  (setq fate-lsp--diagnostics-waiting
        (and lines (not (memq 'all fate-lsp--diagnostics-waiting))
             (append (cl-remove-if (lambda (old) (<= (car lines) (car old) (cadr old) (cadr lines)))
                                   fate-lsp--diagnostics-waiting)
                     (list lines))))
  (unless fate-lsp--diagnostics-waiting (setq fate-lsp--diagnostics-waiting '(all)))
  (fate-lsp--diagnostics-show))

(defun fate-lsp--diagnostics-show ()
  (when fate-lsp--diagnostics-timer (cancel-timer fate-lsp--diagnostics-timer))
  (if (<= fate-lsp-diagnostics-delay 0)
      (while fate-lsp--diagnostics-waiting
        (fate-lsp--report-diagnostics (pop fate-lsp--diagnostics-waiting)))
    ;; An idle timer set when Emacs has been idle for longer runs at once.
    (setq fate-lsp--diagnostics-timer
          (run-with-idle-timer
           fate-lsp-diagnostics-delay nil
           (lambda (buffer)
             (when (buffer-live-p buffer)
               (with-current-buffer buffer
                 (let ((lines (pop fate-lsp--diagnostics-waiting))
                       (line (1- (line-number-at-pos nil t))))
                   (fate-lsp--report-diagnostics lines)
                   ;; The idle timer has asked with the ones before.
                   (when (or (not (consp lines)) (<= (car lines) line (1- (cadr lines))))
                     (fate-lsp--hint-refresh)))
                 ;; Keys are read between two parts.
                 (when fate-lsp--diagnostics-waiting
                   (setq fate-lsp--diagnostics-timer
                         (run-with-timer 0.05 nil (lambda ()
                                                    (when (buffer-live-p buffer)
                                                      (with-current-buffer buffer
                                                        (fate-lsp--diagnostics-show))))))))))
           (current-buffer)))))

(defface fate-lsp-unnecessary '((t :inherit shadow))
  "Face for code a server calls unnecessary, such as a variable never used.")
(defface fate-lsp-deprecated '((t :strike-through t))
  "Face for code a server calls deprecated.")

(defun fate-lsp--draw-tags (beg end diagnostics)
  "Fade or strike out the text of DIAGNOSTICS that servers tag so.
They are all that touch the text from BEG to END."
  (dolist (overlay (overlays-in beg end))
    (when (overlay-get overlay 'fate-lsp-tag) (delete-overlay overlay)))
  (dolist (d diagnostics)
    (dolist (tag (plist-get d :tags))
      (when-let* ((face (pcase tag (1 'fate-lsp-unnecessary) (2 'fate-lsp-deprecated))))
        (let ((overlay (make-overlay (fate-lsp--point (plist-get d :start))
                                     (fate-lsp--point (plist-get d :end)))))
          (overlay-put overlay 'fate-lsp-tag t)
          (overlay-put overlay 'face face))))))

(defun fate-lsp--report-diagnostics (&optional lines)
  "Show the diagnostics of LINES, (FIRST END), or all."
  (if (consp lines)
      (save-restriction
        (widen)
        (fate-lsp--report-part (fate-lsp--point (list (car lines) 0))
                               (if (< (cadr lines) (line-number-at-pos (point-max)))
                                   (fate-lsp--point (list (cadr lines) 0))
                                 (point-max))
                               lines))
    (setq fate-lsp--diagnostics-waiting nil)
    (fate-lsp--report-part (point-min) (point-max) nil)))

(defun fate-lsp--report-part (beg end lines)
  "Show the diagnostics from BEG to END, which are LINES, or all without."
  (let ((diagnostics
         (if lines
             ;; Flymake deletes those that touch the region, such as one that
             ;; begins above it: they are given again.
             (cl-remove-if-not
              (lambda (d)
                (and (< (car (plist-get d :start)) (cadr lines))
                     (or (>= (car (plist-get d :start)) (car lines))
                         (and (>= (car (plist-get d :end)) (car lines))
                              (> (fate-lsp--point (plist-get d :end)) beg)))))
              fate-lsp--diagnostics)
           fate-lsp--diagnostics)))
  (fate-lsp--draw-tags beg end diagnostics)
  (cond
   ((and (fate-lsp--use-flycheck-p) (bound-and-true-p flycheck-mode))
    (flycheck-buffer))
   (fate-lsp--report-fn
    (funcall fate-lsp--report-fn
             (and diagnostics (fate-lsp--map-diagnostics
              (lambda (beg end sev msg)
                (flymake-make-diagnostic
                 (current-buffer) beg end
                 (pcase sev (1 :error) (2 :warning) (_ :note)) msg))
              diagnostics))
             :region (cons beg end))))))

;;;; Edits

(defun fate-lsp--apply-text-edits (edits)
  "Apply EDITS, a list of (:start :end :text), as one undo step."
  (let* ((index 0)
         (located (mapcar (lambda (e)
                            (list (fate-lsp--point (plist-get e :start))
                                  (fate-lsp--point (plist-get e :end))
                                  (cl-incf index)
                                  (plist-get e :text)))
                          edits))
         (group (prepare-change-group)))
    ;; From the end of the buffer backwards, so no edit moves one still to
    ;; come.  At one position the later edit goes first: inserts then end up
    ;; in the order the server gave.
    (pcase-dolist (`(,beg ,end ,_ ,text)
                   (sort located (lambda (a b)
                                   (cl-loop for x in a for y in b
                                            unless (= x y) return (> x y)))))
      (save-excursion
        ;; Keeps point and markers sensible when a formatter replaces a lot.
        (replace-region-contents beg end text)))
    (undo-amalgamate-change-group group)))

(defun fate-lsp--apply-file-operation (change)
  "Create, rename or delete a file as CHANGE says."
  (let ((path (plist-get change :path))
        (overwrite (plist-get change :overwrite))
        (lenient (plist-get change :lenient)))
    (pcase (plist-get change :op)
      ("create"
       (when (or overwrite (not (file-exists-p path)))
         (make-directory (file-name-directory path) t)
         (write-region "" nil path nil 'silent)))
      ("rename"
       (let ((from (plist-get change :from)))
         (unless (and (file-exists-p path) lenient (not overwrite))
           (make-directory (file-name-directory path) t)
           (rename-file from path overwrite)
           ;; A buffer visiting the file follows it; the core is told through
           ;; the mode.  ponytail: buffers under a renamed directory do not.
           (when-let* ((buffer (get-file-buffer from)))
             (with-current-buffer buffer
               (let ((managed fate-lsp-mode))
                 (when managed (fate-lsp-mode -1))
                 (set-visited-file-name path t t)
                 (when managed (fate-lsp-mode 1))))))))
      ("delete"
       (cond
        ((not (file-exists-p path))
         (unless lenient (error "%s does not exist" path)))
        ;; Never silently: a server decided this, not the user.
        ((not (y-or-n-p (format "fate-lsp: delete %s? " (abbreviate-file-name path))))
         (error "Deleting %s was declined" path))
        ((file-directory-p path) (delete-directory path (plist-get change :recursive) t))
        (t (delete-file path t))))
      (op (error "Unknown file operation %s" op)))))

(defun fate-lsp--apply-edit (edit)
  "Apply the workspace EDIT, in order.  Return the number of files touched.
An error stops it; what was applied before stays, as the servers were told."
  (let ((changes (plist-get edit :changes)))
    (dolist (change changes)
      (if (plist-get change :op)
          (fate-lsp--apply-file-operation change)
        (with-current-buffer (find-file-noselect (plist-get change :path))
          (fate-lsp--apply-text-edits (plist-get change :edits)))))
    (length changes)))

(defun fate-lsp--edit-callback (what)
  "Return a request callback that applies the edit it receives."
  (let ((version fate-lsp--version))
    (lambda (edit failure)
      (cond (failure (message "fate-lsp: %s: %s" what failure))
            ((/= version fate-lsp--version) (message "fate-lsp: %s dropped, the buffer changed" what))
            ((null (plist-get edit :changes)) (message "fate-lsp: %s: nothing to change" what))
            (t (message "fate-lsp: %s changed %d file(s)" what (fate-lsp--apply-edit edit)))))))

(defun fate-lsp-rename (&optional name)
  "Rename the symbol at point to NAME everywhere the server knows it.
The server is first asked whether point is on something renamable."
  (interactive)
  (let* ((pos (fate-lsp--pos (point)))
         (target (fate-lsp--request-sync "prepare-rename" :start pos))
         (old (or (plist-get target :placeholder)
                  (and target (buffer-substring-no-properties
                               (fate-lsp--point (plist-get target :start))
                               (fate-lsp--point (plist-get target :end))))
                  (thing-at-point 'symbol t)
                  (user-error "No symbol at point"))))
    (fate-lsp--request "rename" (fate-lsp--edit-callback "rename")
                       :start pos
                       :args (list :name (or name (read-string (format "Rename `%s' to: " old) old))))))

(defun fate-lsp-rename-file (new)
  "Rename the file of this buffer to NEW, and what refers to it elsewhere.
Servers say what has to change in other files, such as imports; those
are changed in their buffers and not saved.  When the servers do not
answer, nothing is renamed; `rename-visited-file' does it without them."
  (interactive
   (progn
     (unless fate-lsp-mode (user-error "fate-lsp-mode is not enabled here"))
     (list (read-file-name "Rename to: " nil nil nil (file-name-nondirectory buffer-file-name)))))
  (let* ((old fate-lsp--path)
         (new (expand-file-name new))
         (new (if (file-directory-p new) (expand-file-name (file-name-nondirectory old) new) new)))
    (when (file-exists-p new) (user-error "%s exists already" (abbreviate-file-name new)))
    (unless (file-exists-p old) (user-error "This buffer has never been saved"))
    (let* ((edit (and (fate-lsp--feature-p "will-rename-files")
                      (fate-lsp--request-sync "will-rename-files" :args (list :to new))))
           (changed (if (plist-get edit :changes) (fate-lsp--apply-edit edit) 0)))
      (fate-lsp--apply-file-operation (list :op "rename" :from old :path new))
      (fate-lsp--send :m "renamed" :from old :to new)
      (message "Renamed to %s%s" (abbreviate-file-name new)
               (if (zerop changed) "" (format "; %d file(s) changed, not saved" changed))))))

(defun fate-lsp--formatter ()
  "The server `fate-lsp-formatters' names for this buffer, or nil."
  (or (alist-get major-mode fate-lsp-formatters)
      (cdr (cl-find-if (lambda (entry) (derived-mode-p (car entry))) fate-lsp-formatters))))

(defun fate-lsp--format-options ()
  `(:tabSize ,tab-width :insertSpaces ,(if indent-tabs-mode :false t)
    ,@(when-let* ((server (fate-lsp--formatter))) (list :server server))))

(defun fate-lsp--project-root ()
  "The directory whose .dir-locals.el holds this buffer's project settings."
  (or (locate-dominating-file default-directory ".dir-locals.el")
      (locate-dominating-file default-directory ".git")
      (plist-get (car (plist-get fate-lsp--info :servers)) :root)
      default-directory))

(defun fate-lsp--choose-formatter (choice)
  "Let the user pick a formatter from CHOICE and save the answer.
CHOICE is what the core sends when several servers can format and none
is configured: (:options NAMES :current NAME :language LANGUAGE)."
  (let* ((mode major-mode)
         (server (completing-read (format "Format %s with: " (plist-get choice :language))
                                  (plist-get choice :options) nil t nil nil (plist-get choice :current)))
         (scope (completing-read (format "Use %s for: " server) '("this project" "all my projects") nil t))
         (root (fate-lsp--project-root)))
    (if (equal scope "all my projects")
        (let ((value (cons (cons mode server) (assq-delete-all mode (copy-alist (default-value 'fate-lsp-formatters))))))
          ;; Emacs started with -Q refuses to write the custom file.
          (condition-case nil
              (customize-save-variable 'fate-lsp-formatters value)
            (error (set-default 'fate-lsp-formatters value)
                   (message "fate-lsp: %s formats %s for this session only; the custom file could not be saved" server mode))))
      ;; The value in the file is the whole alist for this project.
      (let ((value (cons (cons mode server)
                         (assq-delete-all mode (copy-alist (and (local-variable-p 'fate-lsp-formatters)
                                                                fate-lsp-formatters)))))
            (file (expand-file-name ".dir-locals.el" root)))
        (save-window-excursion
          (require (quote files-x))
          (modify-dir-local-variable nil 'fate-lsp-formatters value 'add-or-replace file)
          (save-buffer)
          (kill-buffer))
        (dolist (buffer (buffer-list))
          (with-current-buffer buffer
            (when (and (bound-and-true-p fate-lsp-mode)
                       (file-in-directory-p default-directory root))
              (setq-local fate-lsp-formatters value))))
        (message "fate-lsp: %s formats %s in %s" server mode (abbreviate-file-name file))))))

(defun fate-lsp-choose-formatter ()
  "Choose which server formats buffers of this major mode, and remember it."
  (interactive)
  (fate-lsp--choose-formatter
   (plist-get (fate-lsp--request-sync "formatting" :args `(:choose t ,@(fate-lsp--format-options))) :choose)))

(defun fate-lsp--format (kind &rest keys)
  "Send the formatting request KIND with KEYS and apply its answer.
If the core first needs a formatter chosen, ask, then send it again."
  (let ((apply (fate-lsp--edit-callback "format")))
    (apply #'fate-lsp--request kind
           (lambda (edit failure)
             (if-let* ((choice (plist-get edit :choose)))
                 ;; Not from inside the process filter.
                 (run-at-time 0 nil
                              (lambda (buffer)
                                (when (buffer-live-p buffer)
                                  (with-current-buffer buffer
                                    (fate-lsp--choose-formatter choice)
                                    (apply #'fate-lsp--format kind keys))))
                              (current-buffer))
               (funcall apply edit failure)))
           :args (fate-lsp--format-options) keys)))

(defun fate-lsp-format-buffer ()
  "Format the buffer.
When several servers can and none is chosen, ask once and remember."
  (interactive)
  (fate-lsp--format "formatting"))

(defun fate-lsp--actions-before-save ()
  "Run the code actions of `fate-lsp-code-actions-on-save'.
A slow or failing server never prevents the save."
  (when (and fate-lsp-code-actions-on-save (fate-lsp--feature-p "code-action"))
    (condition-case err
        (let ((fate-lsp-sync-timeout fate-lsp-format-on-save-timeout))
          (dolist (kind fate-lsp-code-actions-on-save)
            ;; One at a time, asking again after each: an action is for
            ;; the text it was offered for.
            (let (done action (tries 0))
              (while (and (< (cl-incf tries) 6)
                          (setq action
                                (cl-find-if
                                 (lambda (a)
                                   (and (string-prefix-p kind (or (plist-get a :kind) ""))
                                        (not (member (cons (plist-get a :server) (plist-get a :title))
                                                     done))))
                                 (save-restriction
                                   (widen)
                                   (fate-lsp--request-sync
                                    "code-action"
                                    :start (fate-lsp--pos (point-min)) :end (fate-lsp--pos (point-max))
                                    :args (list :only (vector kind)))))))
                (push (cons (plist-get action :server) (plist-get action :title)) done)
                (fate-lsp--request-sync "execute-action"
                                        :args (list :index (plist-get action :index)))))))
      (user-error (message "%s; saved without the code actions" (error-message-string err))))))

(defun fate-lsp--format-typed ()
  "Let the server correct the text if what was just typed is for it to act on."
  (when-let* ((typed (cond ((memq last-command-event '(?\r return)) "\n")
                           ((and (eq this-command 'self-insert-command) (char-before))
                            (string (char-before)))))
              ((member typed (plist-get fate-lsp--info :on-type-triggers)))
              (version fate-lsp--version))
    (fate-lsp--request
     "on-type-formatting"
     (lambda (edit _failure)
       (when-let* (((= version fate-lsp--version))
                   (changes (plist-get edit :changes))
                   ;; After what is inserted at point, such as indentation.
                   (point (copy-marker (point) t)))
         (fate-lsp--apply-text-edits (plist-get (car changes) :edits))
         (goto-char point)
         (set-marker point nil)))
     :start (fate-lsp--pos (point))
     :args `(:character ,typed ,@(fate-lsp--format-options)))))

(defun fate-lsp--edits-before-save ()
  "Make the edits servers want in every save.
A slow or failing server never prevents the save."
  (when (fate-lsp--feature-p "will-save-wait-until")
    (condition-case err
        (let* ((fate-lsp-sync-timeout fate-lsp-format-on-save-timeout)
               (edit (fate-lsp--request-sync "will-save-wait-until")))
          (when (plist-get edit :changes) (fate-lsp--apply-edit edit)))
      (user-error (message "%s; saved without the edits of the server" (error-message-string err))))))

(defun fate-lsp--format-before-save ()
  "Format now, waiting briefly: the formatted text is what must be saved.
A slow or failing formatter never prevents the save."
  (fate-lsp--edits-before-save)
  (fate-lsp--actions-before-save)
  (when (and fate-lsp-format-on-save (fate-lsp--feature-p "formatting"))
    (condition-case err
        (cl-flet ((ask () (let ((fate-lsp-sync-timeout fate-lsp-format-on-save-timeout))
                            (fate-lsp--request-sync "formatting" :args (fate-lsp--format-options)))))
          (let ((edit (ask)))
            (when-let* ((choice (plist-get edit :choose)))
              (fate-lsp--choose-formatter choice)
              (setq edit (ask)))
            (when (plist-get edit :changes) (fate-lsp--apply-edit edit))))
      (user-error (message "%s; saved unformatted" (error-message-string err))))))

(defun fate-lsp-format-region (beg end)
  "Format the text between BEG and END."
  (interactive "r")
  (fate-lsp--format "range-formatting" :start (fate-lsp--pos beg) :end (fate-lsp--pos end)))

(defun fate-lsp-code-actions (beg end &optional only)
  "Offer the code actions for the region, or for point, and run the chosen one.
ONLY, a list of kinds such as (\"quickfix\"), restricts what servers offer."
  (interactive (if (use-region-p) (list (region-beginning) (region-end)) (list (point) (point))))
  (let* ((actions (or (apply #'fate-lsp--request-sync "code-action"
                             :start (fate-lsp--pos beg) :end (fate-lsp--pos end)
                             (when only (list :args (list :only (vconcat only)))))
                      (user-error "No code actions here")))
         (multiple (cdr (delete-dups (mapcar (lambda (a) (plist-get a :server)) actions))))
         (choices (mapcar (lambda (a)
                            (cons (if multiple
                                      (format "%s [%s]" (plist-get a :title) (plist-get a :server))
                                    (plist-get a :title))
                                  (plist-get a :index)))
                          actions))
         (choice (completing-read "Code action: " choices nil t)))
    (fate-lsp--request "execute-action"
                       (lambda (_ failure)
                         (when failure (message "fate-lsp: code action: %s" failure)))
                       :args (list :index (cdr (assoc choice choices))))))

;;;; Hover and signatures (ElDoc)

(defun fate-lsp--render-markdown (text)
  "Return TEXT, markdown from a server, fontified and without its markup.
As is where the tree-sitter grammars of `markdown-ts-mode' are missing."
  (if (not (and (treesit-language-available-p 'markdown)
                (treesit-language-available-p 'markdown-inline)))
      text
    (with-temp-buffer
      (insert text)
      (let ((inhibit-message t) (message-log-max nil))
        (ignore-errors
          (require 'markdown-ts-mode)   ; its view mode is not autoloaded
          (delay-mode-hooks (markdown-ts-view-mode))
          (setq-local markdown-ts-hide-markup t)
          (font-lock-ensure)))
      ;; Drop the markup that the mode merely hides.
      (let ((pos (point-min)) parts)
        (while (< pos (point-max))
          (let ((next (next-single-char-property-change pos 'invisible)))
            (unless (get-text-property pos 'invisible) (push (buffer-substring pos next) parts))
            (setq pos next)))
        (string-trim (apply #'concat (nreverse parts)))))))

(defcustom fate-lsp-eldoc-hover nil
  "Whether ElDoc shows the documentation of the thing at point.
Off, ElDoc shows only the signature of the call around point: one line,
so the echo area does not change height as point moves.  The
documentation is shown by `fate-lsp-hover', in a popup."
  :type 'boolean)

(declare-function posframe-show "ext:posframe")
(declare-function posframe-hide "ext:posframe")
(declare-function posframe-poshandler-point-bottom-left-corner-upward "ext:posframe")
(defvar fate-lsp--hover-text nil "What the popup of `fate-lsp-hover' shows.")

(defun fate-lsp--hover-hide ()
  (unless (eq this-command 'fate-lsp-hover)
    (remove-hook 'pre-command-hook #'fate-lsp--hover-hide)
    (setq fate-lsp--hover-text nil)
    (when (fboundp 'posframe-hide) (posframe-hide " *fate-lsp-hover*"))))

(defun fate-lsp-hover ()
  "Show what servers say about the thing at point, in a popup at point.
The popup goes away with the next command.  Called again while it is
shown, the text moves to a window, to scroll or copy from."
  (interactive)
  (cond
   (fate-lsp--hover-text
    (let ((text fate-lsp--hover-text) (this-command nil))
      (fate-lsp--hover-hide)
      (fate-lsp--show-text "documentation" text "")))
   ((not (fate-lsp--feature-p "hover"))
    (user-error "fate-lsp: no server provides documentation here"))
   (t
    (let ((point (point)))
      (fate-lsp--request
       "hover"
       (lambda (text _failure)
         (cond ((not text) (message "fate-lsp: nothing is documented here"))
               ((/= point (point)))     ; moved on: not wanted any more
               ;; shortcut: the popup needs the posframe package and a
               ;; graphical frame; without them the text is shown in a window.
               ((fate-lsp--posframe-p)
                (setq fate-lsp--hover-text (fate-lsp--render-markdown text))
                (posframe-show " *fate-lsp-hover*" :string fate-lsp--hover-text
                               :position (point) :max-width 90 :max-height 24
                               :left-fringe 8 :right-fringe 8 :border-width 1
                               :border-color (face-foreground 'shadow nil t))
                (add-hook 'pre-command-hook #'fate-lsp--hover-hide))
               (t (fate-lsp--show-text "documentation" (fate-lsp--render-markdown text) ""))))
       :start (fate-lsp--pos (point)))))))

(defun fate-lsp-hover-eldoc (callback &rest _)
  "ElDoc function showing what servers say about the thing at point.
Only when `fate-lsp-eldoc-hover' is on."
  (when (and fate-lsp-eldoc-hover (fate-lsp--feature-p "hover"))
    (fate-lsp--request "hover"
                       (lambda (text _failure)
                         (when text (funcall callback (fate-lsp--render-markdown text))))
                       :start (fate-lsp--pos (point)))
    t))

(defcustom fate-lsp-signature-popup nil
  "Whether the signature of the call around point is shown in a popup.
With nil, the default, it is one line in the echo area, through ElDoc,
with the parameter being typed highlighted; `fate-lsp-hover' shows the
full documentation in a popup when asked.
With non-nil a popup opens above the call when a character the server
names is typed (an opening parenthesis, a comma), stays while point is
in the call, and goes away when point leaves it or with
\\[keyboard-quit].  It has the documentation of the parameter and of the
function, and with several overloads \\[fate-lsp-signature-next] and
\\[fate-lsp-signature-previous] go through them.  The popup needs a
graphical frame."
  :type 'boolean)

(defvar fate-lsp--posframe 'unknown "Whether posframe can be loaded; asked once.")
(defun fate-lsp--posframe-p ()
  (when (eq fate-lsp--posframe 'unknown)
    (setq fate-lsp--posframe (and (require 'posframe nil t) t)))
  (and fate-lsp--posframe (display-graphic-p)))

(defvar fate-lsp--signature-buffer nil "The buffer whose signature popup is shown.")
(defvar-local fate-lsp--signature nil "What the popup shows: the core's answer.")
(defvar-local fate-lsp--signature-index nil "The overload the user went to, if any.")
(defvar-local fate-lsp--signature-anchor nil "Where the popup opened: it stays there.")

(defvar-keymap fate-lsp--signature-map
  "M-n" #'fate-lsp-signature-next
  "M-p" #'fate-lsp-signature-previous)
(defvar-local fate-lsp--signature-several nil "Non-nil while a popup with overloads is shown.")
(add-to-list 'minor-mode-map-alist (cons 'fate-lsp--signature-several fate-lsp--signature-map))

(defun fate-lsp--signature-popup-p ()
  (and fate-lsp-signature-popup (fate-lsp--feature-p "signature-help") (fate-lsp--posframe-p)))

(defun fate-lsp--signature-text ()
  "The text of the popup: the signature, then its parameter, then its documentation."
  (let* ((all (plist-get fate-lsp--signature :all))
         (index (if (and fate-lsp--signature-index (< fate-lsp--signature-index (length all)))
                    fate-lsp--signature-index
                  (or (plist-get fate-lsp--signature :index) 0)))
         (shown (if all (nth index all) fate-lsp--signature))
         (label (copy-sequence (plist-get shown :label)))
         (part (lambda (text)
                 (and text (not (string-empty-p text))
                      (concat "\n\n" (fate-lsp--render-markdown text))))))
    (pcase (plist-get shown :param)
      (`(,from ,to)
       (add-face-text-property from (min to (length label))
                               'eldoc-highlight-function-argument nil label)))
    (concat (and all (propertize (format "%d/%d  " (1+ index) (length all)) 'face 'shadow))
            label
            (funcall part (plist-get shown :pdoc))
            (funcall part (plist-get shown :doc)))))

(defun fate-lsp--signature-show ()
  (unless fate-lsp--signature-anchor (setq fate-lsp--signature-anchor (point)))
  (setq fate-lsp--signature-buffer (current-buffer)
        fate-lsp--signature-several (and (plist-get fate-lsp--signature :all) t))
  (posframe-show " *fate-lsp-signature*" :string (fate-lsp--signature-text)
                 ;; Above the call: the completion popup opens below point.
                 :position fate-lsp--signature-anchor
                 :poshandler #'posframe-poshandler-point-bottom-left-corner-upward
                 :max-width 90 :max-height 8
                 :left-fringe 8 :right-fringe 8 :border-width 1
                 :border-color (face-foreground 'shadow nil t))
  (add-hook 'post-command-hook #'fate-lsp--signature-left))

(defun fate-lsp--signature-hide ()
  (remove-hook 'post-command-hook #'fate-lsp--signature-left)
  (when (buffer-live-p fate-lsp--signature-buffer)
    (with-current-buffer fate-lsp--signature-buffer
      (setq fate-lsp--signature nil fate-lsp--signature-index nil
            fate-lsp--signature-anchor nil fate-lsp--signature-several nil)))
  (setq fate-lsp--signature-buffer nil)
  (when (fboundp 'posframe-hide) (posframe-hide " *fate-lsp-signature*")))

(defun fate-lsp--signature-left ()
  "Hide the popup once another buffer is current."
  (unless (eq (current-buffer) fate-lsp--signature-buffer) (fate-lsp--signature-hide)))

(defun fate-lsp--signature-post-command ()
  "Ask for the signature after a character that opens one, and while one is shown."
  (cond
   ((eq this-command 'keyboard-quit) (when fate-lsp--signature (fate-lsp--signature-hide)))
   ((and (or fate-lsp--signature
             (and (eq this-command 'self-insert-command) (char-before)
                  (member (string (char-before))
                          (plist-get fate-lsp--info :signature-triggers))))
         (not (memq this-command '(fate-lsp-signature-next fate-lsp-signature-previous)))
         (fate-lsp--signature-popup-p))
    (let ((point (point)))
      (fate-lsp--request
       "signature-help"
       (lambda (sig _failure)
         (cond ((/= point (point)))     ; asked again since
               (sig (setq fate-lsp--signature sig) (fate-lsp--signature-show))
               (fate-lsp--signature (fate-lsp--signature-hide))))
       :start (fate-lsp--pos (point)))))))

(defun fate-lsp-signature-next (&optional step)
  "Show the next overload in the signature popup."
  (interactive)
  (when-let* ((all (plist-get fate-lsp--signature :all)))
    ;; shortcut: the server is not told which overload is looked at, so it
    ;; goes on naming the active parameter of its own choice.
    (setq fate-lsp--signature-index
          (mod (+ (or step 1) (or fate-lsp--signature-index (plist-get fate-lsp--signature :index) 0))
               (length all)))
    (fate-lsp--signature-show)))

(defun fate-lsp-signature-previous ()
  "Show the previous overload in the signature popup."
  (interactive)
  (fate-lsp-signature-next -1))

(defun fate-lsp-signature-eldoc (callback &rest _)
  "ElDoc function showing the signature of the call around point.
Not when the popup shows it (`fate-lsp-signature-popup')."
  (when (and (fate-lsp--feature-p "signature-help") (not (fate-lsp--signature-popup-p)))
    (fate-lsp--request
     "signature-help"
     (lambda (sig _failure)
       (when-let* ((label (plist-get sig :label)))
         ;; One line: the echo area must not grow and shrink while typing.
         (setq label (string-replace "\n" " " label))
         (pcase (plist-get sig :param)
           (`(,from ,to)
            (add-face-text-property from (min to (length label))
                                    'eldoc-highlight-function-argument nil label)))
         (funcall callback label :echo label)))
     :start (fate-lsp--pos (point)))
    t))

;;;; Navigation (Xref) and symbols (Imenu)

(defun fate-lsp-xref-backend ()
  (and (fate-lsp--feature-p "definition") 'fate-lsp))

(defun fate-lsp--xrefs (places &optional summary)
  (mapcar (lambda (place)
            (xref-make (let ((text (funcall (or summary (lambda (p) (plist-get p :text))) place)))
                         (if (string-empty-p text) (plist-get place :path) text))
                       (xref-make-file-location (plist-get place :path)
                                                (1+ (plist-get place :line))
                                                (plist-get place :chars))))
          places))

;; The server works from the position, not the name, so the identifier is a dummy.
(cl-defmethod xref-backend-identifier-at-point ((_backend (eql fate-lsp)))
  (propertize (or (thing-at-point 'symbol t) "symbol at point") 'fate-lsp-at-point t))

(cl-defmethod xref-backend-identifier-completion-table ((_backend (eql fate-lsp))) nil)

(cl-defmethod xref-backend-definitions ((_backend (eql fate-lsp)) _identifier)
  (setq fate-lsp--peek-noun (concat fate-lsp--xref-kind "s"))
  (fate-lsp--xrefs (fate-lsp--request-sync fate-lsp--xref-kind :start (fate-lsp--pos (point)))))

(cl-defmethod xref-backend-references ((_backend (eql fate-lsp)) _identifier)
  ;; Many places take a server long, and Emacs is not to stand still for it.
  (when fate-lsp--xref-later (throw 'fate-lsp--later (fate-lsp--pos (point))))
  (setq fate-lsp--peek-noun "references")
  (fate-lsp--xrefs (fate-lsp--request-sync "references" :start (fate-lsp--pos (point)))))

(cl-defmethod xref-backend-apropos ((_backend (eql fate-lsp)) pattern)
  (fate-lsp--xrefs (fate-lsp--request-sync "workspace-symbol" :args (list :query pattern))
                   (lambda (place)
                     (if-let* ((container (plist-get place :container)))
                         (format "%s (%s)" (plist-get place :name) container)
                       (plist-get place :name)))))

(defun fate-lsp--find (kind)
  (unless (fate-lsp--feature-p kind) (user-error "No server provides %s here" kind))
  (let ((fate-lsp--xref-kind kind))
    (xref-find-definitions (xref-backend-identifier-at-point 'fate-lsp))))

(defun fate-lsp-find-implementation ()
  "Find implementations of the symbol at point."
  (interactive)
  (fate-lsp--find "implementation"))

(defun fate-lsp-find-type-definition ()
  "Find the definition of the type of the symbol at point."
  (interactive)
  (fate-lsp--find "type-definition"))

(defun fate-lsp-find-declaration ()
  "Find the declaration of the symbol at point."
  (interactive)
  (fate-lsp--find "declaration"))

;;;; Peek: definitions and references in a panel under the line of point

(defcustom fate-lsp-peek t
  "Non-nil means references are shown in a panel under the line of point.
So are definitions when there are several; a single one is gone to.
The panel has the source around the chosen place and, beside it, the
places by file; see `fate-lsp-peek-map' for its keys.  With nil, or in a
terminal, they are shown as `xref-show-xrefs-function' and
`xref-show-definitions-function' say for other buffers."
  :type 'boolean)

(defface fate-lsp-peek-line '((t :inherit hl-line :extend t))
  "Face for the line of the chosen place in the panel, and for its row in the list.")
(defface fate-lsp-peek-match '((t :inherit (bold lazy-highlight)))
  "Face for the symbol at the chosen place.")
(defface fate-lsp-peek-file '((t :inherit font-lock-function-name-face :weight bold))
  "Face for the file names in the panel.")
(defface fate-lsp-peek '((t :inherit default))
  "Face for the panel; its background sets the panel apart from the code.")
(defface fate-lsp-peek-title '((t :inherit header-line :extend t))
  "Face for the line at the top of the panel.")
(defface fate-lsp-peek-border '((t :inherit font-lock-function-name-face))
  "Face whose foreground is the colour of the line around the panel.")

(defconst fate-lsp--peek-rows 12 "Lines of source in the panel.")
(defvar fate-lsp--peek nil
  "The panel that is open, a plist:
:items VECTOR of xref items, :rows VECTOR of the list beside the source, each
the index of an item or (FILE . COUNT), :index N, :noun STRING, :symbol STRING,
:alist of xref, :buffer and :point of where it was asked, :sources ALIST.")

(defun fate-lsp--peek-p ()
  (and fate-lsp-peek (fate-lsp--posframe-p)))

(defun fate-lsp--peek-source (file)
  "Return a buffer with the text of FILE, coloured as its mode colours it."
  (or (get-file-buffer file)
      (cdr (assoc file (plist-get fate-lsp--peek :sources)))
      (let ((buffer (generate-new-buffer " *fate-lsp-peek-source*" t)))
        (with-current-buffer buffer
          (ignore-errors (insert-file-contents file))
          ;; The mode, for its colours, without its hooks: they would start
          ;; servers and checkers for a buffer nobody edits.
          (let ((buffer-file-name file) (enable-local-variables nil) (inhibit-message t))
            (ignore-errors (delay-mode-hooks (set-auto-mode)))))
        (plist-put fate-lsp--peek :sources
                   (cons (cons file buffer) (plist-get fate-lsp--peek :sources)))
        buffer)))

(defun fate-lsp--peek-text (beg end)
  "Return the text between BEG and END with its faces and nothing else."
  (let ((text (buffer-substring-no-properties beg end)) (pos beg))
    (while (< pos end)
      (let ((next (min end (next-single-char-property-change pos 'face nil end))))
        (when-let* ((face (get-char-property pos 'face)))
          (put-text-property (- pos beg) (- next beg) 'face face text))
        (setq pos next)))
    (string-replace "\t" "    " text)))

(defun fate-lsp--peek-preview (item)
  "Return the lines of source around ITEM, the line of ITEM marked."
  (let* ((location (xref-item-location item))
         (line (xref-file-location-line location))
         (column (or (xref-file-location-column location) 0))
         rows)
    (with-current-buffer (fate-lsp--peek-source (xref-location-group location))
      (save-excursion
        (save-restriction
          (widen)
          (goto-char (point-min))
          (forward-line (1- line))
          (let* ((target (point))
                 (beg (progn (forward-line (- (/ fate-lsp--peek-rows 3))) (point)))
                 (number (- line (count-lines beg target)))
                 (end (progn (forward-line fate-lsp--peek-rows) (point))))
            (ignore-errors (font-lock-ensure beg end))
            (goto-char beg)
            (while (< (point) end)
              (let ((text (fate-lsp--peek-text (point) (pos-eol)))
                    (prefix (propertize (format "%4d " number) 'face 'line-number)))
                (when (= (point) target)
                  (save-excursion
                    (forward-char (min column (- (pos-eol) (point))))
                    (when-let* ((symbol (bounds-of-thing-at-point 'symbol))
                                (tabs (- (length text) (- (pos-eol) target))))
                      ;; shortcut: off by the tabs before it on a line with tabs.
                      (add-face-text-property (min (length text) (- (car symbol) target))
                                              (min (length text) (+ tabs (- (cdr symbol) target)))
                                              'fate-lsp-peek-match nil text)))
                  (setq text (propertize text 'fate-lsp-peek-target t)))
                (push (concat prefix text) rows))
              (setq number (1+ number))
              (forward-line 1))))))
    (nreverse rows)))

(defun fate-lsp--peek-file-row (file count width)
  "Return the row of FILE, which has COUNT places, WIDTH wide."
  (let ((count (format "%d " count))
        (dir (directory-file-name
              (file-relative-name (file-name-directory file) default-directory))))
    ;; An icon is not as wide as it says: the count is put at the
    ;; edge by the display, with room left before it.
    (concat
     (truncate-string-to-width
      (concat (propertize "▾ " 'face 'fate-lsp-calls-chevron)
              (fate-lsp--icon 'file (file-name-nondirectory file))
              (propertize (file-name-nondirectory file) 'face 'fate-lsp-peek-file)
              (unless (equal dir ".")
                (concat "  " (propertize dir 'face 'fate-lsp-calls-file))))
      (- width (length count) 3) nil nil "…")
     (propertize " " 'display `(space :align-to (- right ,(length count))))
     (propertize count 'face 'fate-lsp-calls-file))))

(defun fate-lsp--peek-item-row (item)
  "Return the row of ITEM: its line number and its text."
  (let ((symbol (regexp-quote (plist-get fate-lsp--peek :symbol)))
        (text (string-trim (substring-no-properties (xref-item-summary item))))
        (start 0))
    ;; shortcut: every place the name is in the line is marked, not the one meant.
    (unless (string-empty-p symbol)
      (while (string-match (concat "\\_<" symbol "\\_>") text start)
        (add-face-text-property (match-beginning 0) (match-end 0)
                                'fate-lsp-peek-match nil text)
        (setq start (match-end 0))))
    (concat (propertize (format "  %5d  " (xref-file-location-line (xref-item-location item)))
                        'face 'line-number)
            text)))

(defun fate-lsp--peek-list (items index width)
  "Return the rows in view of the list of ITEMS by file, each WIDTH wide.
The cdr of the value is the row of the item at INDEX."
  ;; ▾ icon name  dir            3
  ;;     12  matched line
  ;; Only what is in view is made: there can be many thousands of places.
  (let* ((rows (plist-get fate-lsp--peek :rows))
         (chosen (seq-position rows index #'eql))
         (offset (max 0 (min (- chosen (/ fate-lsp--peek-rows 2))
                             (- (length rows) fate-lsp--peek-rows)))))
    (cons (mapcar (lambda (row)
                    (if (consp row)
                        (fate-lsp--peek-file-row (car row) (cdr row) width)
                      (fate-lsp--peek-item-row (aref items row))))
                  (seq-subseq rows offset (min (length rows) (+ offset fate-lsp--peek-rows))))
          (- chosen offset))))

(defun fate-lsp--peek-fit (text width &optional face)
  "Return TEXT as wide as WIDTH exactly, in FACE as well if given."
  (let ((fitted (truncate-string-to-width text width nil ?\s "…")))
    (when face (add-face-text-property 0 (length fitted) face t fitted))
    fitted))

(defun fate-lsp--peek-render (width)
  "Return the text of the panel, WIDTH columns wide."
  ;;  icon shapes.rs  src                        area  3 of 5 references
  ;;    7  pub fn sum(..) {            │ ▾ icon shapes.rs             3
  ;;    8      a.area() + b.area()     │       4  shape.area() * 2
  (let* ((peek fate-lsp--peek)
         (items (plist-get peek :items))
         (index (plist-get peek :index))
         (item (aref items index))
         (file (xref-location-group (xref-item-location item)))
         (several (> (length items) 1))
         (right (if several (max 28 (/ width 3)) 0))
         (left (- width right (if several 3 0)))
         (preview (fate-lsp--peek-preview item))
         (list (and several (fate-lsp--peek-list items index right)))
         (dir (directory-file-name
               (file-relative-name (file-name-directory file) default-directory)))
         (where (concat " " (fate-lsp--icon 'file (file-name-nondirectory file))
                        (propertize (file-name-nondirectory file) 'face 'fate-lsp-peek-file)
                        (unless (equal dir ".")
                          (concat "  " (propertize dir 'face 'fate-lsp-calls-file)))))
         (what (concat (propertize (plist-get peek :symbol) 'face 'fate-lsp-peek-match)
                       (propertize (if several
                                       (format "  %d of %d %s " (1+ index) (length items)
                                               (plist-get peek :noun))
                                     (format "  %s " (string-remove-suffix
                                                      "s" (plist-get peek :noun))))
                                   'face 'shadow)))
         (key (lambda (keys does)
                (concat (propertize keys 'face 'help-key-binding)
                        (propertize (concat " " does "   ") 'face 'shadow))))
         lines)
    (push (let ((title (concat (truncate-string-to-width
                                where (max 1 (- width (string-width what) 3)) nil nil "…")
                               (propertize " " 'display
                                           `(space :align-to (- right ,(string-width what))))
                               what)))
            (add-face-text-property 0 (length title) 'fate-lsp-peek-title t title)
            title)
          lines)
    (dotimes (row fate-lsp--peek-rows)
      (let* ((source (or (nth row preview) ""))
             (entry (and list (nth row (car list)))))
        (push (concat
               (fate-lsp--peek-fit source left
                                   (and (get-text-property (max 0 (1- (length source)))
                                                           'fate-lsp-peek-target source)
                                        'fate-lsp-peek-line))
               (when several
                 (concat (propertize " │ " 'face 'fate-lsp-calls-chevron)
                         ;; A file's row ends at the edge by itself.
                         (if (and entry (text-property-not-all 0 (length entry) 'display nil entry))
                             entry
                           (fate-lsp--peek-fit (or entry "") right
                                               (and (eql row (cdr list))
                                                    'fate-lsp-peek-line))))))
              lines)))
    (push (fate-lsp--peek-fit
           (concat " " (if several (funcall key "M-n M-p" "choose") "")
                   (funcall key "RET" "go there") (funcall key "M-RET" "other window")
                   (funcall key "C-o" "as a list") (funcall key "C-g" "close"))
           width)
          lines)
    (setq lines (nreverse lines))
    ;; The line at the top is of its colour to the edge.
    (concat (car lines) (propertize "\n" 'face 'fate-lsp-peek-title)
            (mapconcat #'identity (cdr lines) "\n"))))

(defun fate-lsp--peek-draw ()
  "Show the panel under the line where it was asked for, as wide as the window."
  (with-current-buffer (plist-get fate-lsp--peek :buffer)
    (let ((width (max 40 (- (window-body-width) 2))))
      (posframe-show " *fate-lsp-peek*"
                     :string (fate-lsp--peek-render width)
                     :position (plist-get fate-lsp--peek :point)
                     :poshandler (lambda (info)
                                   (cons (plist-get info :parent-window-left)
                                         (cdr (posframe-poshandler-point-bottom-left-corner info))))
                     :width width :min-width width :min-height (+ 2 fate-lsp--peek-rows)
                     :lines-truncate t
                     :background-color (face-background 'fate-lsp-peek nil 'default)
                     :border-width 1
                     :border-color (face-foreground 'fate-lsp-peek-border nil 'default)))))

(defun fate-lsp--peek-close ()
  (when fate-lsp--peek
    (mapc (lambda (source) (kill-buffer (cdr source))) (plist-get fate-lsp--peek :sources))
    (setq fate-lsp--peek nil)
    (posframe-hide " *fate-lsp-peek*")))

(defun fate-lsp-peek-next (&optional n)
  "Choose the next place in the panel, or the Nth after."
  (interactive "p")
  (let ((count (length (plist-get fate-lsp--peek :items))))
    (plist-put fate-lsp--peek :index (mod (+ (plist-get fate-lsp--peek :index) (or n 1)) count))
    (fate-lsp--peek-draw)))

(defun fate-lsp-peek-previous (&optional n)
  "Choose the previous place in the panel, or the Nth before."
  (interactive "p")
  (fate-lsp-peek-next (- (or n 1))))

(defun fate-lsp--peek-leave (visit)
  "Close the panel, then call VISIT with the chosen item and what xref was told."
  (let ((item (aref (plist-get fate-lsp--peek :items) (plist-get fate-lsp--peek :index)))
        (items (append (plist-get fate-lsp--peek :items) nil))
        (alist (plist-get fate-lsp--peek :alist)))
    (fate-lsp--peek-close)
    (funcall visit item items alist)))

(defun fate-lsp-peek-visit ()
  "Go to the chosen place."
  (interactive)
  (fate-lsp--peek-leave
   (lambda (item _items alist) (xref-pop-to-location item (assoc-default 'display-action alist)))))

(defun fate-lsp-peek-visit-other-window ()
  "Go to the chosen place in another window."
  (interactive)
  (fate-lsp--peek-leave (lambda (item _items _alist) (xref-pop-to-location item 'window))))

(defun fate-lsp-peek-list ()
  "Show the places of the panel as a list, as other buffers show theirs."
  (interactive)
  (fate-lsp--peek-leave
   (lambda (_item items alist)
     (funcall (default-value 'xref-show-xrefs-function) (lambda () items) alist))))

(defun fate-lsp-peek-close ()
  "Close the panel."
  (interactive)
  (fate-lsp--peek-close))

(defvar-keymap fate-lsp-peek-map
  :doc "Keys while the panel of `fate-lsp-peek' is open.  Any other key closes it."
  "M-n" #'fate-lsp-peek-next
  "M-p" #'fate-lsp-peek-previous
  "<down>" #'fate-lsp-peek-next
  "<up>" #'fate-lsp-peek-previous
  "RET" #'fate-lsp-peek-visit
  "M-RET" #'fate-lsp-peek-visit-other-window
  "C-o" #'fate-lsp-peek-list
  "C-g" #'fate-lsp-peek-close
  "<escape>" #'fate-lsp-peek-close)

(defun fate-lsp--peek-open (items alist noun)
  "Open the panel on ITEMS, a list of xref items; ALIST is what xref passes."
  (fate-lsp--peek-close)
  ;; The places of a file together, the files in the order they came.
  (let ((groups (make-hash-table :test #'equal)) files rows (n 0))
    (dolist (item items)
      (let ((file (xref-location-group (xref-item-location item))))
        (unless (gethash file groups) (push file files))
        (push item (gethash file groups))))
    (setq items (mapcan (lambda (file)
                          (let ((places (nreverse (gethash file groups))))
                            (push (cons file (length places)) rows)
                            (dolist (_ places) (push n rows) (setq n (1+ n)))
                            (sort places :key (lambda (item)
                                                (xref-file-location-line (xref-item-location item))))))
                        (nreverse files)))
    (setq rows (vconcat (nreverse rows)))
    (setq fate-lsp--peek (list :items (vconcat items) :rows rows :index 0 :noun noun :alist alist
                               :symbol (or (thing-at-point 'symbol t) "")
                               :buffer (current-buffer) :point (point) :sources nil)))
  (fate-lsp--peek-draw)
  (set-transient-map fate-lsp-peek-map
                     (lambda () (memq this-command '(fate-lsp-peek-next fate-lsp-peek-previous)))
                     (lambda ()
                       ;; The commands that leave close it themselves, once
                       ;; they have read what was chosen.
                       (unless (memq this-command '(fate-lsp-peek-visit fate-lsp-peek-list
                                                    fate-lsp-peek-visit-other-window))
                         (fate-lsp--peek-close)))))

(defun fate-lsp--peek-show (fetcher alist definitions)
  "Show what FETCHER returns in the panel, or as other buffers show theirs."
  (let ((items (funcall fetcher))
        (noun fate-lsp--peek-noun))
    (setq fate-lsp--peek-noun nil)
    (cond
     ((and definitions (not (cdr items)))
      (xref-pop-to-location (car items) (assoc-default 'display-action alist)))
     ((and noun (fate-lsp--peek-p)
           (cl-every (lambda (item) (xref-file-location-p (xref-item-location item))) items))
      (fate-lsp--peek-open items alist noun))
     (t (funcall (default-value (if definitions 'xref-show-definitions-function
                                  'xref-show-xrefs-function))
                 (lambda () items) alist)))))

(defun fate-lsp--peek-show-xrefs (fetcher alist)
  (let* (items
         (later (catch 'fate-lsp--later
                  (setq items (let ((fate-lsp--xref-later t)) (funcall fetcher)))
                  nil)))
    (if later
        (fate-lsp--references later alist)
      (fate-lsp--peek-show (lambda () items) alist nil))))

(defun fate-lsp--references (position alist)
  "Ask for the references to what is at POSITION and show them when they arrive.
ALIST is what xref passes.  An edit or \\[keyboard-quit] takes the question back."
  (let ((symbol (or (thing-at-point 'symbol t) "symbol at point"))
        (point (point))
        id)
    (message "fate-lsp: looking for references to %s..." symbol)
    (setq id (fate-lsp--request
              "references"
              (lambda (places failure)
                (when (eql id fate-lsp--references) ; not asked again since
                  (setq fate-lsp--references nil)
                  (cond
                   (failure (message "fate-lsp: no references to %s: %s" symbol failure))
                   ((null places) (message "No references found for: %s" symbol))
                   ;; Not from inside the process filter: what shows them may prompt.
                   (t (run-at-time 0 nil #'fate-lsp--references-show
                                   (current-buffer) point places alist)))))
              :start position)
          fate-lsp--references id)))

(defun fate-lsp--references-show (buffer point places alist)
  "Show PLACES, the references asked for at POINT in BUFFER.
Someone who has moved on in the meantime gets them as a list in another
window: the panel would take the keys they are typing."
  (when (buffer-live-p buffer)
    (message nil)
    (if (and (eq buffer (window-buffer)) (= point (window-point)))
        (with-current-buffer buffer
          (setq fate-lsp--peek-noun "references")
          (fate-lsp--peek-show (lambda () (fate-lsp--xrefs places)) alist nil))
      (let ((items (fate-lsp--xrefs places)))
        (save-selected-window
          (xref--show-xref-buffer (lambda () items) `((window . ,(selected-window)))))))))

(defun fate-lsp--peek-show-definitions (fetcher alist)
  (fate-lsp--peek-show fetcher alist t))

;;;; Calls: who calls a function and what it calls, as a tree in a side window
;; Types, with those above and below them, are shown in the same tree.

(defface fate-lsp-calls-name '((t :inherit font-lock-function-name-face :weight bold))
  "Face for the names of functions in the tree of calls.")
(defface fate-lsp-calls-file '((t :inherit shadow :height 0.9))
  "Face for the file beside a name, and for the counts, in the tree of calls.")
(defface fate-lsp-calls-chevron '((t :inherit shadow))
  "Face for the mark that says whether a function is unfolded.")

(defconst fate-lsp--calls-kinds
  '(("incoming-calls" "call-hierarchy" "outgoing-calls" "is called by" "caller")
    ("outgoing-calls" "call-hierarchy" "incoming-calls" "calls" "callee")
    ("supertypes" "type-hierarchy" "subtypes" "derives from" "supertype")
    ("subtypes" "type-hierarchy" "supertypes" "is the base of" "subtype"))
  "What the tree can show: (KIND FEATURE OTHER-DIRECTION VERB NOUN).")

(defvar-local fate-lsp--calls nil
  "What the tree shows, a plist: :kind of request, :symbol, :origin MARKER, :nodes.
A node is a plist: :name, :path, :def [LINE BYTE-COLUMN], :sites, a list
of places of the core, :state, nil before it is asked, `open', `closed'
`leaf' or `again' for one that is its own caller, :children, nodes, and
:trail, the nodes above it.")

(defun fate-lsp--icon (kind name)
  "An icon of nerd-icons for the file NAME, or with KIND `function' or `type'."
  (if (not (require 'nerd-icons nil t))
      ""
    (concat (pcase kind
              ('function (nerd-icons-codicon "nf-cod-symbol_method" :face 'fate-lsp-calls-name))
              ('type (nerd-icons-codicon "nf-cod-symbol_class" :face 'fate-lsp-calls-name))
              (_ (nerd-icons-icon-for-file name)))
            " ")))

(defun fate-lsp--calls-nodes (places)
  "Return PLACES as nodes, one for each function, in the order they came."
  (let (nodes)
    (dolist (place places)
      (let* ((key (list (plist-get place :name) (plist-get place :path)
                        (append (plist-get place :def) nil)))
             (node (cdr (assoc key nodes))))
        (unless node
          (setq node (list :name (car key) :path (cadr key) :def (plist-get place :def)
                           :sites nil :state nil :children nil))
          (push (cons key node) nodes))
        (plist-put node :sites (nconc (plist-get node :sites) (list place)))))
    (mapcar #'cdr (nreverse nodes))))

(defun fate-lsp--calls-ask (kind path position)
  "Return the nodes of KIND for what is at POSITION, [LINE BYTE-COLUMN], in PATH."
  ;; shortcut: the file is visited to ask about it and stays open; have the
  ;; core keep the items of the server if the buffers left behind get in the way.
  (with-current-buffer (or (get-file-buffer path) (find-file-noselect path))
    (unless fate-lsp-mode
      (user-error "fate-lsp is not on in %s" (file-name-nondirectory path)))
    (fate-lsp--calls-nodes (fate-lsp--request-sync kind :start (vconcat position)))))

(defun fate-lsp--calls-insert (node depth called)
  ;;   ▾ λ sum  shapes.rs                      2
  ;;        8  a.area() + b.area()
  (let* ((indent (make-string (* 2 depth) ?\s))
         (sites (plist-get node :sites))
         (count (number-to-string (length sites)))
         (width (length (number-to-string
                         (1+ (apply #'max (mapcar (lambda (s) (plist-get s :line)) sites)))))))
    (insert (propertize
             (concat indent
                     (propertize (pcase (plist-get node :state)
                                   ('open "▾") ('leaf " ") ('again "↻") (_ "▸"))
                                 'face 'fate-lsp-calls-chevron)
                     " " (fate-lsp--icon (if (member (plist-get fate-lsp--calls :kind) '("supertypes" "subtypes"))
                                             'type 'function)
                                         nil)
                     (propertize (plist-get node :name) 'face 'fate-lsp-calls-name)
                     "  " (propertize (file-name-nondirectory (plist-get node :path))
                                      'face 'fate-lsp-calls-file)
                     (propertize " " 'display `(space :align-to (- right ,(1+ (length count)))))
                     (propertize count 'face 'fate-lsp-calls-file))
             'fate-lsp-call (list node))
            (if (bobp) "\n" (propertize "\n" 'line-height 1.6)))
    (dolist (site sites)
      (insert (propertize
               (concat indent
                       (propertize (format (format "    %%%dd  " width) (1+ (plist-get site :line)))
                                   'face 'line-number)
                       (let ((text (copy-sequence (plist-get site :text))))
                         ;; shortcut: the first place the name is in the line, not the one meant.
                         (when (and called (string-match (concat "\\_<" (regexp-quote called) "\\_>") text))
                           (add-face-text-property (match-beginning 0) (match-end 0)
                                                   'fate-lsp-peek-match nil text))
                         text))
               'fate-lsp-call (list node site))
              "\n"))
    (when (eq (plist-get node :state) 'open)
      (dolist (child (plist-get node :children))
        (fate-lsp--calls-insert child (1+ depth) (and called (plist-get node :name)))))))

(defun fate-lsp--calls-render ()
  "Draw the tree again, point staying on its line."
  (let* ((inhibit-read-only t)
         (line (line-number-at-pos))
         (incoming (equal (plist-get fate-lsp--calls :kind) "incoming-calls"))
         (nodes (plist-get fate-lsp--calls :nodes))
         (words (nthcdr 3 (assoc (plist-get fate-lsp--calls :kind) fate-lsp--calls-kinds)))
         (right (format "%d %s%s " (length nodes) (cadr words)
                        (if (= (length nodes) 1) "" "s"))))
    (erase-buffer)
    (dolist (node nodes)
      (fate-lsp--calls-insert node 0 (and incoming (plist-get fate-lsp--calls :symbol))))
    (goto-char (point-min))
    (forward-line (1- line))
    (dolist (window (get-buffer-window-list nil nil t))
      (set-window-point window (point)))
    (setq header-line-format
          (list " " (propertize (string-replace "%" "%%" (plist-get fate-lsp--calls :symbol))
                                'face 'fate-lsp-peek-match)
                (propertize (concat "  " (car words)) 'face 'shadow)
                (propertize " " 'display `(space :align-to (- right ,(string-width right))))
                (propertize right 'face 'shadow)))))

(defun fate-lsp--calls-at-point ()
  (or (get-text-property (pos-bol) 'fate-lsp-call) (user-error "No call on this line")))

(defun fate-lsp-calls-toggle ()
  "Unfold the function at point to its own callers, or callees; or fold it."
  (interactive)
  (let ((node (car (fate-lsp--calls-at-point))))
    (pcase (plist-get node :state)
      ('nil (let ((children (fate-lsp--calls-ask (plist-get fate-lsp--calls :kind)
                                                 (plist-get node :path) (plist-get node :def))))
              ;; A function that calls itself, or one further up, is not unfolded again.
              (let ((key (lambda (n) (list (plist-get n :name) (plist-get n :path)
                                           (append (plist-get n :def) nil))))
                    (trail (cons node (plist-get node :trail))))
                (dolist (child children)
                  (plist-put child :trail trail)
                  (when (member (funcall key child) (mapcar key trail))
                    (plist-put child :state 'again))))
              (plist-put node :children children)
              (plist-put node :state (if children 'open 'leaf))
              (unless children (message "Nothing further for %s" (plist-get node :name)))))
      ('again (message "%s is already above" (plist-get node :name)))
      ('open (plist-put node :state 'closed))
      ('closed (plist-put node :state 'open)))
    ;; To the line of the name, which stays when what is under it goes.
    (while (and (cdr (get-text-property (pos-bol) 'fate-lsp-call)) (zerop (forward-line -1))))
    (fate-lsp--calls-render)))

(defun fate-lsp--calls-show ()
  "Show what the line at point is about in the window of code; return that window."
  (pcase-let* ((`(,node ,site) (fate-lsp--calls-at-point))
               (window (get-mru-window nil nil t))
               (path (plist-get (or site node) :path)))
    (set-window-buffer window (or (get-file-buffer path) (find-file-noselect path)))
    (with-selected-window window
      (goto-char (fate-lsp--point
                  (if site (list (plist-get site :line) (plist-get site :col))
                    (append (plist-get node :def) nil))))
      (recenter)
      (pulse-momentary-highlight-one-line))
    window))

(defun fate-lsp-calls-preview ()
  "Show the call at point, or the function, in the window of code.
Point stays in the tree."
  (interactive)
  (fate-lsp--calls-show))

(defun fate-lsp-calls-visit ()
  "Go to the call at point, or to the function on a line with a name."
  (interactive)
  (select-window (fate-lsp--calls-show)))

(defun fate-lsp-calls-next (&optional n)
  "Move to the next line of the tree, or N lines on."
  (interactive "p")
  (forward-line (or n 1))
  (when (eobp) (forward-line -1)))

(defun fate-lsp-calls-previous (&optional n)
  "Move to the previous line of the tree, or N lines back."
  (interactive "p")
  (forward-line (- (or n 1))))

(defun fate-lsp-calls-refresh (&optional other)
  "Ask again for the calls of the tree; with OTHER, for the other direction."
  (interactive)
  (let* ((origin (plist-get fate-lsp--calls :origin))
         (kind (plist-get fate-lsp--calls :kind))
         (kind (if other (nth 2 (assoc kind fate-lsp--calls-kinds)) kind)))
    (unless (buffer-live-p (marker-buffer origin)) (user-error "Its buffer is gone"))
    (with-current-buffer (marker-buffer origin)
      (save-excursion (goto-char origin) (fate-lsp--calls kind)))))

(defun fate-lsp-calls-other-direction ()
  "Show what the function calls in place of who calls it, or the reverse.
For a type, those below it in place of those above, or the reverse."
  (interactive)
  (fate-lsp-calls-refresh t))

(defvar-keymap fate-lsp-calls-mode-map
  "TAB" #'fate-lsp-calls-toggle
  "SPC" #'fate-lsp-calls-preview
  "RET" #'fate-lsp-calls-visit
  "n" #'fate-lsp-calls-next
  "p" #'fate-lsp-calls-previous
  "t" #'fate-lsp-calls-other-direction
  "g" #'fate-lsp-calls-refresh
  "?" #'describe-mode)

(define-derived-mode fate-lsp-calls-mode special-mode "Calls"
  "Who calls a function, or what it calls, as a tree.
Under each name are the lines that call, or the line that defines.
Or the types above or below a type, in the same way.
\\<fate-lsp-calls-mode-map>
\\[fate-lsp-calls-toggle] unfolds a function to its own callers, or folds it.
\\[fate-lsp-calls-preview] shows the line in the window of code.
\\[fate-lsp-calls-visit] goes there.
\\[fate-lsp-calls-other-direction] turns callers into callees and back.
\\[fate-lsp-calls-refresh] asks again and \\[quit-window] closes the tree."
  (setq-local truncate-lines t
              line-spacing 0.15
              cursor-type nil           ; the highlighted line is the cursor
              mode-line-format nil      ; the line at the top says it all
              revert-buffer-function (lambda (&rest _) (fate-lsp-calls-refresh)))
  (hl-line-mode 1))

(defun fate-lsp--calls (kind)
  "Show the answer to KIND, of `fate-lsp--calls-kinds', for point as a tree."
  (let ((feature (nth 1 (assoc kind fate-lsp--calls-kinds))))
    (unless (fate-lsp--feature-p feature)
      (user-error "No server provides %s here" feature)))
  (let ((nodes (fate-lsp--calls-nodes
                (fate-lsp--request-sync kind :start (fate-lsp--pos (point)))))
        (symbol (or (thing-at-point 'symbol t) ""))
        (origin (point-marker))
        (directory default-directory))
    (unless nodes (user-error "No %ss found" (nth 4 (assoc kind fate-lsp--calls-kinds))))
    (with-current-buffer (get-buffer-create "*fate-lsp calls*")
      (unless (derived-mode-p 'fate-lsp-calls-mode) (fate-lsp-calls-mode))
      (setq default-directory directory
            fate-lsp--calls (list :kind kind :symbol symbol :origin origin :nodes nodes))
      (goto-char (point-min))
      (fate-lsp--calls-render)
      (select-window
       (display-buffer (current-buffer)
                       '((display-buffer-reuse-window display-buffer-in-side-window)
                         (side . right) (window-width . 0.3)))))))

(defun fate-lsp-incoming-calls ()
  "Show who calls the function at point, as a tree in a side window.
See `fate-lsp-calls-mode' for its keys."
  (interactive)
  (fate-lsp--calls "incoming-calls"))

(defun fate-lsp-outgoing-calls ()
  "Show what the function at point calls, as a tree in a side window.
See `fate-lsp-calls-mode' for its keys."
  (interactive)
  (fate-lsp--calls "outgoing-calls"))

(defun fate-lsp-supertypes ()
  "Show what the type at point derives from, as a tree in a side window.
See `fate-lsp-calls-mode' for its keys."
  (interactive)
  (fate-lsp--calls "supertypes"))

(defun fate-lsp-subtypes ()
  "Show what derives from the type at point, as a tree in a side window.
See `fate-lsp-calls-mode' for its keys."
  (interactive)
  (fate-lsp--calls "subtypes"))

(defun fate-lsp-imenu ()
  "Imenu index from the server's document symbols."
  (if (not (fate-lsp--feature-p "document-symbol"))
      (and fate-lsp--imenu-fallback (funcall fate-lsp--imenu-fallback))
    (cl-labels ((convert (symbol)
                  (let ((name (plist-get symbol :name))
                        (pos (fate-lsp--point (plist-get symbol :pos)))
                        (children (plist-get symbol :children)))
                    (if children
                        `(,name (,name . ,pos) ,@(mapcar #'convert children))
                      (cons name pos)))))
      (mapcar #'convert (fate-lsp--request-sync "document-symbol")))))

(defconst fate-lsp--symbol-kinds
  ["" "File" "Module" "Namespace" "Package" "Class" "Method" "Property" "Field"
   "Constructor" "Enum" "Interface" "Function" "Variable" "Constant" "String"
   "Number" "Boolean" "Array" "Object" "Key" "Null" "EnumMember" "Struct"
   "Event" "Operator" "TypeParameter"]
  "The names of the protocol's kinds of symbol, by number.")

(defun fate-lsp-symbol-trail (&optional refreshed)
  "Return the symbols point is in, from outside to inside, without waiting.
Each is a plist of :name, :kind (the protocol's name of it, as \"Class\")
and :point, where its name is.  The answer is from the symbols the server
last listed; when the buffer has changed since, they are asked for again
and REFRESHED, if given, is called in this buffer once they are here."
  (when (fate-lsp--feature-p "document-symbol")
    (let ((tick (buffer-chars-modified-tick)))
      (unless (eql tick fate-lsp--symbols-tick)
        (setq fate-lsp--symbols-tick tick fate-lsp--symbols-pending t)
        (fate-lsp--request
         "document-symbol"
         (lambda (symbols failure)
           ;; Everyone who asked while the answer was on its way.
           (let ((waiting (prog1 fate-lsp--symbols-waiting
                            (setq fate-lsp--symbols-waiting nil
                                  fate-lsp--symbols-pending nil))))
             (unless failure
               (setq fate-lsp--symbols symbols)
               (mapc #'funcall waiting))))))
      (when (and refreshed fate-lsp--symbols-pending)
        (cl-pushnew refreshed fate-lsp--symbols-waiting)))
    (let ((at (append (fate-lsp--pos (point)) nil)) trail)
      (cl-labels ((before-p (a b) (or (< (car a) (car b))
                                      (and (= (car a) (car b)) (<= (cadr a) (cadr b)))))
                  (walk (symbols)
                    (dolist (symbol symbols)
                      (when (and (before-p (plist-get symbol :from) at)
                                 (before-p at (plist-get symbol :to)))
                        (push (list :name (plist-get symbol :name)
                                    :kind (aref fate-lsp--symbol-kinds
                                                (min 26 (or (plist-get symbol :kind) 0)))
                                    :point (fate-lsp--point (plist-get symbol :pos)))
                              trail)
                        (walk (plist-get symbol :children))))))
        (walk fate-lsp--symbols))
      (nreverse trail))))

;;;; Inlay hints

(defun fate-lsp--inlay-refresh ()
  "Ask for the hints of the visible text if they may be out of date."
  (when (and (bound-and-true-p fate-lsp-inlay-hints-mode)
             (fate-lsp--feature-p "inlay-hint")
             (eq (current-buffer) (window-buffer)))
    (let* ((beg (window-start)) (end (window-end nil t))
           (state (list (buffer-chars-modified-tick) beg end fate-lsp--inlay-epoch)))
      (unless (equal state fate-lsp--inlay-state)
        (fate-lsp--request
         "inlay-hint"
         (lambda (hints failure)
           (unless failure
             (setq fate-lsp--inlay-state state)
             (remove-overlays nil nil 'fate-lsp-inlay t)
             (dolist (hint hints)
               (let* ((pos (fate-lsp--point (plist-get hint :pos)))
                      (overlay (make-overlay pos pos)))
                 (overlay-put overlay 'fate-lsp-inlay t)
                 (overlay-put overlay 'before-string
                              (propertize (concat (and (plist-get hint :left) " ")
                                                  (plist-get hint :text)
                                                  (and (plist-get hint :right) " "))
                                          'face 'fate-lsp-inlay-hint 'cursor t))))))
         :start (fate-lsp--pos beg) :end (fate-lsp--pos end))))))

(defun fate-lsp--highlight-refresh ()
  "Mark the other occurrences of the symbol at point."
  (when (and (bound-and-true-p fate-lsp-highlight-mode)
             (fate-lsp--feature-p "document-highlight")
             (eq (current-buffer) (window-buffer)))
    (let ((tick (buffer-chars-modified-tick)))
      ;; Moving within a marked occurrence changes nothing.
      (unless (and (eql tick fate-lsp--highlight-tick)
                   (cl-some (lambda (o) (overlay-get o 'fate-lsp-highlight))
                            (overlays-in (max (point-min) (1- (point))) (min (point-max) (1+ (point))))))
        (fate-lsp--request
         "document-highlight"
         (lambda (marks failure)
           (unless failure
             (setq fate-lsp--highlight-tick tick)
             (remove-overlays nil nil 'fate-lsp-highlight t)
             (dolist (mark marks)
               (let ((overlay (make-overlay (fate-lsp--point (plist-get mark :start))
                                            (fate-lsp--point (plist-get mark :end)))))
                 (overlay-put overlay 'fate-lsp-highlight t)
                 (overlay-put overlay 'face 'fate-lsp-highlight)))))
         :start (fate-lsp--pos (point)))))))

;;;; Code lenses

(defface fate-lsp-code-lens '((t :inherit shadow :height 0.9))
  "Face for what servers say above a line, such as how often it is used.")

(defvar-local fate-lsp--lens-state nil "What the code lenses on screen were asked for.")

(defvar-keymap fate-lsp--lens-map
  "<mouse-1>" #'fate-lsp--lens-click)

(defun fate-lsp--lens-run (lens)
  "Do what LENS, as the core sent it, is for."
  (fate-lsp--request "run-code-lens"
                     (lambda (_ failure)
                       (when failure (message "fate-lsp: %s: %s" (plist-get lens :title) failure)))
                     :args (list :index (plist-get lens :index) :title (plist-get lens :title))))

(defun fate-lsp--lens-click (event)
  "Run the code lens that EVENT clicked."
  (interactive "e")
  (pcase-let* ((position (event-start event))
               (`(,string . ,at) (posn-string position)))
    (when-let* ((lens (and string (get-text-property at 'fate-lsp-lens string))))
      (select-window (posn-window position))
      (fate-lsp--lens-run lens))))

(defun fate-lsp-run-code-lens ()
  "Run a code lens of the line at point; with several, ask which.
They need not be shown for that (`fate-lsp-code-lens-mode')."
  (interactive)
  (unless (fate-lsp--feature-p "code-lens") (user-error "No server provides code-lens here"))
  (let* ((line (1- (line-number-at-pos nil t)))
         (lenses (or (cl-remove line (fate-lsp--request-sync "code-lens" :start (vector line 0)
                                                             :end (vector line 0))
                                :key (lambda (lens) (plist-get lens :line)) :test-not #'eql)
                     (user-error "No code lens on this line")))
         (choices (mapcar (lambda (lens) (cons (plist-get lens :title) lens)) lenses)))
    (fate-lsp--lens-run
     (if (cdr choices)
         (cdr (assoc (completing-read "Code lens: " choices nil t) choices))
       (car lenses)))))

(defun fate-lsp--lens-draw (lenses)
  "Show LENSES above their lines, those of one line beside each other."
  (remove-overlays nil nil 'fate-lsp-lens t)
  (pcase-dolist (`(,line . ,lenses) (seq-group-by (lambda (lens) (plist-get lens :line)) lenses))
    (let* ((start (fate-lsp--point (list line 0)))
           (overlay (make-overlay start start))
           (indent (save-excursion
                     (goto-char start)
                     (buffer-substring-no-properties
                      start (progn (skip-chars-forward " \t") (point))))))
      (overlay-put overlay 'fate-lsp-lens t)
      (overlay-put overlay 'before-string
                   (concat indent
                           (mapconcat (lambda (lens)
                                        (propertize (plist-get lens :title)
                                                    'face 'fate-lsp-code-lens
                                                    'mouse-face 'highlight
                                                    'keymap fate-lsp--lens-map
                                                    'fate-lsp-lens lens))
                                      lenses (propertize " | " 'face 'fate-lsp-code-lens))
                           "\n")))))

(defun fate-lsp--lens-refresh ()
  "Ask for the code lenses if those of the visible text may be out of date."
  (when (and (bound-and-true-p fate-lsp-code-lens-mode)
             (fate-lsp--feature-p "code-lens")
             (eq (current-buffer) (window-buffer)))
    (let* ((beg (window-start)) (end (window-end nil t))
           (state (list (buffer-chars-modified-tick) beg end fate-lsp--inlay-epoch)))
      (unless (equal state fate-lsp--lens-state)
        (fate-lsp--request
         "code-lens"
         (lambda (lenses failure)
           ;; Those on screen stay until there are others: lines do not jump
           ;; while one types.
           (unless failure
             (setq fate-lsp--lens-state state)
             (fate-lsp--lens-draw lenses)))
         :start (fate-lsp--pos beg) :end (fate-lsp--pos end))))))

;;;; Folding

(defun fate-lsp--folds (beg end)
  "Return the overlays that hide text between BEG and END."
  (cl-remove-if-not (lambda (o) (overlay-get o 'fate-lsp-fold)) (overlays-in beg end)))

(defun fate-lsp--fold-ranges ()
  "Return what servers say can be folded, a list of (FIRST-LINE LAST-LINE)."
  (unless (fate-lsp--feature-p "folding-range") (user-error "No server provides folding-range here"))
  (or (fate-lsp--request-sync "folding-range") (user-error "Nothing to fold here")))

(defun fate-lsp--fold (range)
  "Hide the lines of RANGE after its first."
  (let* ((beg (save-excursion (goto-char (fate-lsp--point (list (car range) 0))) (pos-eol)))
         (end (save-excursion (goto-char (fate-lsp--point (list (cadr range) 0))) (pos-eol)))
         (overlay (make-overlay beg end)))
    (add-to-invisibility-spec '(fate-lsp-fold . t))
    (overlay-put overlay 'fate-lsp-fold t)
    (overlay-put overlay 'invisible 'fate-lsp-fold)
    (overlay-put overlay 'evaporate t)
    (overlay-put overlay 'isearch-open-invisible #'delete-overlay)
    (when (< beg (point) (1+ end)) (goto-char beg))))

(defun fate-lsp-fold-toggle ()
  "Fold the innermost block around point to its first line, or unfold it.
What a block is, servers say: a function, a comment, the imports."
  (interactive)
  (if-let* ((folds (cl-remove (pos-eol) (fate-lsp--folds (pos-eol) (min (point-max) (1+ (pos-eol))))
                              :key #'overlay-start :test-not #'=)))
      (mapc #'delete-overlay folds)
    (let* ((line (1- (line-number-at-pos nil t)))
           (around (cl-remove-if-not (lambda (r) (<= (car r) line (cadr r))) (fate-lsp--fold-ranges))))
      (unless around (user-error "Nothing to fold here"))
      (fate-lsp--fold (car (sort around :key (lambda (r) (- (cadr r) (car r)))))))))

(defun fate-lsp-fold-all ()
  "Fold every block of the buffer."
  (interactive)
  (let ((ranges (fate-lsp--fold-ranges)))
    (fate-lsp-unfold-all)
    (mapc #'fate-lsp--fold ranges)))

(defun fate-lsp-unfold-all ()
  "Show all that `fate-lsp-fold-toggle' and `fate-lsp-fold-all' have hidden."
  (interactive)
  (save-restriction
    (widen)
    (mapc #'delete-overlay (fate-lsp--folds (point-min) (point-max)))))

;;;; Selecting by syntax

(defvar-local fate-lsp--selection nil
  "While selecting, (TICK RANGES . REGIONS).
RANGES are those around where it began, from the inside out, and REGIONS
what was selected before, the latest first.  Each is (BEG . END).")

(defun fate-lsp--select (region)
  "Make REGION, (BEG . END), the region; none if it is empty."
  (goto-char (car region))
  (if (= (car region) (cdr region))
      (deactivate-mark)
    (push-mark (cdr region) t t)
    (setq deactivate-mark nil)))

(defun fate-lsp--selecting-p ()
  (and (memq last-command '(fate-lsp-expand-selection fate-lsp-shrink-selection))
       (eql (car fate-lsp--selection) (buffer-chars-modified-tick))))

(defun fate-lsp-expand-selection ()
  "Select what is around point, then around that: a name, a call, a statement.
\\[fate-lsp-shrink-selection] goes back."
  (interactive)
  (unless (fate-lsp--feature-p "selection-range")
    (user-error "No server provides selection-range here"))
  (let ((region (if (use-region-p) (cons (region-beginning) (region-end)) (cons (point) (point)))))
    (unless (fate-lsp--selecting-p)
      (setq fate-lsp--selection
            (cons (buffer-chars-modified-tick)
                  (list (mapcar (lambda (range)
                                  (cons (fate-lsp--point (car range)) (fate-lsp--point (cadr range))))
                                (fate-lsp--request-sync "selection-range"
                                                        :start (fate-lsp--pos (car region))))))))
    (let ((larger (cl-find-if (lambda (range)
                                (and (<= (car range) (car region)) (>= (cdr range) (cdr region))
                                     (not (equal range region))))
                              (cadr fate-lsp--selection))))
      (if (not larger)
          (message "Nothing larger to select")
        (push region (cddr fate-lsp--selection))
        (fate-lsp--select larger)))))

(defun fate-lsp-shrink-selection ()
  "Select again what was selected before `fate-lsp-expand-selection'."
  (interactive)
  (if (and (fate-lsp--selecting-p) (cddr fate-lsp--selection))
      (fate-lsp--select (pop (cddr fate-lsp--selection)))
    (message "Nothing smaller to select")))

;;;; Links

(defun fate-lsp-open-link ()
  "Follow the link at point: to a page, or to a file."
  (interactive)
  (unless (fate-lsp--feature-p "document-link") (user-error "No server provides document-link here"))
  (fate-lsp--request "document-link"
                     (lambda (found failure)
                       (cond (failure (message "fate-lsp: %s" failure))
                             ((not found) (message "fate-lsp: no link here"))))
                     :start (fate-lsp--pos (point))))

;;;; The hint that a quick fix exists

(when (fboundp 'define-fringe-bitmap)
  ;; A light bulb, as far as eight by eight goes.
  (define-fringe-bitmap 'fate-lsp-quick-fix
    [#x3c #x7e #xff #xff #x7e #x3c #x3c #x18] nil nil 'center))

(defvar-local fate-lsp--hint-state nil "Where and for what text the hint was last worked out.")

(defun fate-lsp--hint-refresh ()
  "Mark the line of point if a server has a quick fix for it."
  (when (and fate-lsp-quick-fix-hint
             (display-graphic-p)
             (fate-lsp--feature-p "code-action")
             (eq (current-buffer) (window-buffer))
             (not (active-minibuffer-window)))
    (let ((state (list (point) (buffer-chars-modified-tick))))
      (unless (and (equal state (car fate-lsp--hint-state))
                   (eq fate-lsp--diagnostics (cdr fate-lsp--hint-state)))
        (setq fate-lsp--hint-state (cons state fate-lsp--diagnostics))
        (remove-overlays nil nil 'fate-lsp-hint t)
        (let ((line (1- (line-number-at-pos nil t))))
          ;; Quick fixes are for diagnostics: no diagnostic, no question.
          (when (cl-some (lambda (d) (<= (car (plist-get d :start)) line (car (plist-get d :end))))
                         fate-lsp--diagnostics)
            (fate-lsp--request
             "code-action"
             (lambda (actions _failure)
               (when (and actions (equal state (list (point) (buffer-chars-modified-tick))))
                 (remove-overlays nil nil 'fate-lsp-hint t)
                 (let ((overlay (make-overlay (pos-bol) (pos-bol))))
                   (overlay-put overlay 'fate-lsp-hint t)
                   (overlay-put overlay 'before-string
                                (propertize "!" 'display
                                            '(left-fringe fate-lsp-quick-fix fate-lsp-quick-fix))))))
             :start (fate-lsp--pos (point)) :end (fate-lsp--pos (point))
             ;; The actions a command is offering stay as they are.
             :args (list :only ["quickfix"] :automatic t))))))))

;;;; Semantic tokens

(defcustom fate-lsp-semantic-token-faces
  '(("namespace" . font-lock-constant-face)
    ("type" . font-lock-type-face) ("class" . font-lock-type-face)
    ("enum" . font-lock-type-face) ("interface" . font-lock-type-face)
    ("struct" . font-lock-type-face) ("typeParameter" . font-lock-type-face)
    ("parameter" . font-lock-variable-name-face)
    ("variable" . font-lock-variable-use-face)
    ("variable.declaration" . font-lock-variable-name-face)
    ("property" . font-lock-property-use-face)
    ("enumMember" . font-lock-constant-face)
    ("function" . font-lock-function-call-face)
    ("function.declaration" . font-lock-function-name-face)
    ("function.definition" . font-lock-function-name-face)
    ("method" . font-lock-function-call-face)
    ("method.declaration" . font-lock-function-name-face)
    ("method.definition" . font-lock-function-name-face)
    ("macro" . font-lock-preprocessor-face)
    ("decorator" . font-lock-preprocessor-face))
  "Faces for the kinds of token servers name.
A key is a token type, or TYPE.MODIFIER for a type that carries that
modifier, which wins.  Types not listed (keywords, strings, comments,
numbers, operators) keep the colours of the major mode."
  :type '(alist :key-type string :value-type face))

(defcustom fate-lsp-semantic-modifier-faces
  '(("deprecated" . fate-lsp-deprecated))
  "Faces added for the modifiers of a token, whatever its type."
  :type '(alist :key-type string :value-type face))

(defvar-local fate-lsp--tokens nil
  "The tokens of the lines of this buffer that have been in a window.
A plist: :state of the text they are of, :parts LIST of (FIRST LAST . VECTOR),
:types LIST :modifiers LIST :faces TABLE.")
(defvar-local fate-lsp--tokens-asked nil "What tokens have been asked for and not answered.")
(defvar-local fate-lsp--tokens-tries 0 "Answers without tokens in a row.")
(defvar-local fate-lsp--tokens-seen nil "Whether a server has ever had tokens for this buffer.")
(defvar-local fate-lsp--tokens-timer nil "Set when lines without tokens have been drawn.")

(defun fate-lsp--token-face (tokens type bits)
  "Return the faces of a token with the TYPE index and modifier BITS of TOKENS."
  (let* ((table (plist-get tokens :faces))
         (key (+ (* type 65536) bits))
         (known (gethash key table 'unknown)))
    (if (not (eq known 'unknown))
        known
      (let* ((name (nth type (plist-get tokens :types)))
             (modifiers (cl-loop for modifier in (plist-get tokens :modifiers)
                                 for bit = 1 then (* 2 bit)
                                 unless (zerop (logand bits bit)) collect modifier))
             (base (or (cl-some (lambda (m) (alist-get (concat name "." m) fate-lsp-semantic-token-faces
                                                       nil nil #'equal))
                                modifiers)
                       (alist-get name fate-lsp-semantic-token-faces nil nil #'equal)))
             (extra (delq nil (mapcar (lambda (m) (alist-get m fate-lsp-semantic-modifier-faces
                                                             nil nil #'equal))
                                      modifiers))))
        (puthash key (if base (cons base extra) extra) table)))))

(defun fate-lsp--tokens-part (first last)
  "Return the part of the tokens that has all the lines FIRST to LAST."
  (cl-find-if (lambda (part) (and (<= (car part) first) (>= (cadr part) last)))
              (plist-get fate-lsp--tokens :parts)))

(defun fate-lsp--tokens-fontify (beg end)
  "Colour the tokens between BEG and END.  Called by jit-lock after font-lock.
Not while the text is newer than the tokens: they would be in the wrong
places, and the new ones are on their way."
  (when (eql (car (plist-get fate-lsp--tokens :state)) (buffer-chars-modified-tick))
    (save-excursion
      (save-restriction
        (widen)
        (let* ((tokens fate-lsp--tokens)
               (line (progn (goto-char beg) (forward-line 0) (1- (line-number-at-pos))))
               (last (+ line (count-lines (point) end)))
               (bytes (position-bytes (point)))
               (part (fate-lsp--tokens-part line (1- last)))
               (data (cddr part))
               (lo 0) (hi (/ (length data) 5)) (count hi))
          ;; Scrolled to: asked for at once, not when Emacs is idle.
          (unless (or part fate-lsp--tokens-timer)
            (setq fate-lsp--tokens-timer
                  (run-at-time 0 nil (lambda (buffer)
                                       (when (buffer-live-p buffer)
                                         (with-current-buffer buffer
                                           (setq fate-lsp--tokens-timer nil)
                                           (fate-lsp--tokens-refresh))))
                               (current-buffer))))
          ;; The first token on or after the first line.
          (while (< lo hi)
            (let ((mid (/ (+ lo hi) 2)))
              (if (< (aref data (* 5 mid)) line) (setq lo (1+ mid)) (setq hi mid))))
          (with-silent-modifications
            (while (and (< lo count) (<= (aref data (* 5 lo)) last))
              (let* ((i (* 5 lo)) (at (aref data i)))
                (when (> at line)
                  (forward-line (- at line))
                  (setq line at bytes (position-bytes (point))))
                (when-let* ((faces (fate-lsp--token-face tokens (aref data (+ i 3)) (aref data (+ i 4))))
                            (from (byte-to-position (+ bytes (aref data (+ i 1)))))
                            (to (byte-to-position (+ bytes (aref data (+ i 2))))))
                  (dolist (face faces) (add-face-text-property from to face))))
              (setq lo (1+ lo)))))))
    nil))

(defun fate-lsp--tokens-wanted (state)
  "Return the (START END) to ask the tokens of, positions for the core.
That is what a window shows and as much again on both sides; nil when
the tokens of STATE are there for every window."
  (cl-loop
   for window in (get-buffer-window-list nil nil t)
   for beg = (window-start window) for end = (or (window-end window t) (point-max))
   for first = (aref (fate-lsp--pos beg) 0) for last = (aref (fate-lsp--pos end) 0)
   unless (and (equal state (plist-get fate-lsp--tokens :state))
               (fate-lsp--tokens-part first last))
   return (save-excursion
            (save-restriction
              (widen)
              (let ((height (1+ (- last first))))
                (list (progn (goto-char beg) (forward-line (- height)) (fate-lsp--pos (point)))
                      (progn (goto-char end) (forward-line height) (fate-lsp--pos (line-end-position)))))))))

(defun fate-lsp--tokens-arrived (state first last answer)
  "Draw ANSWER, the tokens of the lines FIRST to LAST in STATE of the text."
  (let* ((data (vconcat (plist-get answer :data)))
         (old (fate-lsp--tokens-part first last))
         ;; The servers' view changed, and not that of these lines.
         (same (and old (eql (car state) (car (plist-get fate-lsp--tokens :state)))
                    (= (car old) first) (= (cadr old) last) (equal (cddr old) data))))
    (when data (setq fate-lsp--tokens-seen t))
    (unless (equal state (plist-get fate-lsp--tokens :state))
      (setq fate-lsp--tokens (list :state state :parts nil
                                   :types (plist-get answer :types)
                                   :modifiers (plist-get answer :modifiers)
                                   :faces (make-hash-table))))
    (push (cons first (cons last data)) (plist-get fate-lsp--tokens :parts))
    (unless same
      (save-restriction
        (widen)
        (jit-lock-refontify (fate-lsp--point (list first 0))
                            (fate-lsp--point (list (1+ last) 0)))))))

(defun fate-lsp--tokens-refresh ()
  "Ask for the tokens of the lines in view that have none, or old ones."
  (when (and (bound-and-true-p fate-lsp-semantic-tokens-mode)
             (fate-lsp--feature-p "semantic-tokens"))
    (when-let* ((state (list (buffer-chars-modified-tick) fate-lsp--inlay-epoch))
                (wanted (fate-lsp--tokens-wanted state))
                (asked (cons state wanted))
                ;; Asked once, however often this is called.
                ((not (equal asked fate-lsp--tokens-asked))))
      (setq fate-lsp--tokens-asked asked)
      (fate-lsp--request
       "semantic-tokens"
       (lambda (tokens failure)
         ;; Not when something else has been asked since.
         (when (equal asked fate-lsp--tokens-asked)
           (setq fate-lsp--tokens-asked nil)
           (cond
            ;; An answer about text that has changed since is of no use.
            ((not (eql (car state) (buffer-chars-modified-tick))))
            ;; A server still loading answers with nothing or an error, and
            ;; an idle Emacs would never ask again.
            ((or failure (null tokens)
                 (not (or (plist-get tokens :data) fate-lsp--tokens-seen)))
             (when (< (cl-incf fate-lsp--tokens-tries) 30)
               (run-with-timer 1 nil (lambda (buffer)
                                       (when (buffer-live-p buffer)
                                         (with-current-buffer buffer (fate-lsp--tokens-refresh))))
                               (current-buffer))))
            (t
             (setq fate-lsp--tokens-tries 0)
             (fate-lsp--tokens-arrived state (aref (car wanted) 0) (aref (cadr wanted) 0) tokens)
             ;; Another window may show other lines.
             (fate-lsp--tokens-refresh)))))
       :start (car wanted) :end (cadr wanted)))))

(defun fate-lsp--idle ()
  ;; The buffer on screen: one shown without a command, as by emacsclient, is
  ;; not current before the next key.
  (with-current-buffer (window-buffer)
    (when (bound-and-true-p fate-lsp-mode)
      (fate-lsp--tokens-refresh)
      (fate-lsp--hint-refresh)
      (fate-lsp--inlay-refresh)
      (fate-lsp--lens-refresh)
      (fate-lsp--highlight-refresh))))

(defun fate-lsp--ensure-idle-timer ()
  (unless fate-lsp--idle-timer
    (setq fate-lsp--idle-timer (run-with-idle-timer 0.3 t #'fate-lsp--idle))))

(define-minor-mode fate-lsp-inlay-hints-mode
  "Show the inlay hints of the visible text, refreshed when Emacs is idle."
  :lighter nil
  (remove-overlays nil nil 'fate-lsp-inlay t)
  (setq fate-lsp--inlay-state nil)
  (when fate-lsp-inlay-hints-mode (fate-lsp--ensure-idle-timer)))

(define-minor-mode fate-lsp-code-lens-mode
  "Show the code lenses of servers above their lines, such as \"3 references\".
A click runs one, as does `fate-lsp-run-code-lens' on its line.  They are
refreshed when Emacs is idle."
  :lighter nil
  (remove-overlays nil nil 'fate-lsp-lens t)
  (setq fate-lsp--lens-state nil)
  (when fate-lsp-code-lens-mode
    (fate-lsp--ensure-idle-timer)
    (fate-lsp--lens-refresh)))

(define-minor-mode fate-lsp-semantic-tokens-mode
  "Colour names by what servers say they are, refreshed when Emacs is idle.
The major mode goes on colouring keywords, strings and comments, and
everything while you type; see `fate-lsp-semantic-token-faces'."
  :lighter nil
  (setq fate-lsp--tokens nil fate-lsp--tokens-asked nil
        fate-lsp--tokens-tries 0 fate-lsp--tokens-seen nil)
  (if fate-lsp-semantic-tokens-mode
      (progn
        ;; After font-lock, which clears the faces of what it colours again.
        (add-hook 'jit-lock-functions #'fate-lsp--tokens-fontify 90 t)
        (fate-lsp--ensure-idle-timer))
    (remove-hook 'jit-lock-functions #'fate-lsp--tokens-fontify t))
  (jit-lock-refontify))

(define-minor-mode fate-lsp-highlight-mode
  "Highlight the other occurrences of the symbol at point when Emacs is idle."
  :lighter nil
  (remove-overlays nil nil 'fate-lsp-highlight t)
  (setq fate-lsp--highlight-tick nil)
  (when fate-lsp-highlight-mode (fate-lsp--ensure-idle-timer)))

;;;; Mode

(defun fate-lsp--mode-line-describe (event)
  "Run `fate-lsp-describe' for the window whose mode line EVENT clicked."
  (interactive "e")
  (with-selected-window (posn-window (event-start event))
    (fate-lsp-describe)))

(defun fate-lsp--mode-line ()
  "\"LSP\" in the colour of the state of the servers, which the tooltip lists."
  (let (failed warned busy percent lines)
    (seq-doseq (s (plist-get fate-lsp--info :servers))
      (let* ((name (plist-get s :name))
             (state (plist-get s :state))
             (status (alist-get name fate-lsp--status nil nil #'equal))
             (progress (alist-get name fate-lsp--progress nil nil #'equal)))
        (cond ((or (equal state "exited") (eql (car status) 1)) (setq failed t))
              (status (setq warned t)))
        (when (or progress (equal state "starting")) (setq busy t))
        ;; The least advanced server is the one waited for.
        (when (and progress (string-match "\\([0-9]+\\)%\\'" progress))
          (let ((n (string-to-number (match-string 1 progress))))
            (setq percent (if percent (min percent n) n))))
        (push (concat name ": "
                      (string-join (seq-remove #'string-empty-p
                                               (list state (or progress "") (or (cadr status) "")))
                                   ", "))
              lines)))
    (propertize (cond ((or failed warned) "LSP!")
                      ;; Doubled: the mode line reads % as the start of a construct.
                      (percent (format "LSP %d%%%%" percent))
                      (busy "LSP…")
                      (t "LSP"))
                'face (cond (failed 'error) ((or warned busy) 'warning) (lines 'success) (t 'shadow))
                'mouse-face 'mode-line-highlight
                'help-echo (concat (if lines (string-join (nreverse lines) "\n") "No language server")
                                   "\nmouse-1: Describe the servers")
                'local-map (make-mode-line-mouse-map 'mouse-1 #'fate-lsp--mode-line-describe))))

;; Not a lighter: many mode lines hide those of minor modes.
(add-to-list 'mode-line-misc-info '(fate-lsp-mode ("" (:eval (fate-lsp--mode-line)) " ")))

(defun fate-lsp--close ()
  (when fate-lsp--path
    (remhash fate-lsp--path fate-lsp--buffers)
    (when (process-live-p fate-lsp--process)
      (fate-lsp--send :m "close" :path fate-lsp--path))))

(defun fate-lsp--saved ()
  (fate-lsp--send :m "save" :path fate-lsp--path))

(defface fate-lsp-describe-title '((t :inherit font-lock-function-name-face :weight bold :height 1.3))
  "Face for the file and the servers in the report of `fate-lsp-describe'.")
(defface fate-lsp-describe-heading '((t :inherit fate-lsp-peek-title :weight bold))
  "Face for the headings in the report of `fate-lsp-describe'.")

(defun fate-lsp--describe-paint (group face &optional display)
  "Give GROUP of the last match FACE, and show it as DISPLAY if non-nil."
  (when (match-beginning group)
    (add-text-properties (match-beginning group) (match-end group)
                         `(face ,face ,@(when display (list 'display display))))))

(defun fate-lsp--describe-label (label)
  "Show the last match as LABEL, on a line of its own under the server."
  (fate-lsp--describe-paint 0 'shadow (concat (unless (eq (match-beginning 0) (pos-bol)) "\n")
                                              (format "    %-11s" label))))

(defun fate-lsp--describe-server ()
  "Dress the line of a server, which starts at point."
  (when (looking-at "\\(server \\)\\(.+?\\)\\(   state: \\|   NOT STARTED: \\)\\([^ \n]+\\)")
    (let ((face (pcase (match-string 4)
                  ("ready" 'success) ("starting" 'warning) (_ 'error))))
      (fate-lsp--describe-paint 1 face "● ")
      (fate-lsp--describe-paint 2 'fate-lsp-describe-title)
      (if (string-search "NOT" (match-string 3))
          (fate-lsp--describe-paint 3 face "  not started: ")
        (fate-lsp--describe-paint 3 face "  ")
        (fate-lsp--describe-paint 4 face)))
    (dolist (label '("root" "positions" "restarts"))
      (when (re-search-forward (format "   %s: " label) (pos-eol) t)
        (fate-lsp--describe-label label)))))

(defun fate-lsp--describe-gap (width)
  "Return a gap up to the second column, after a first one WIDTH wide."
  `(space :align-to ,(+ 4 (min width 60))))

(defun fate-lsp--describe-rows (regexp faces)
  "Dress the lines from point to the next empty one that match REGEXP.
FACES are those of its groups; group 2 is the gap after the first column.
Return how that gap is shown."
  (let ((start (point)) (width 0))
    (dolist (align '(nil t))
      (goto-char start)
      (while (not (or (eobp) (eolp)))
        (when (looking-at regexp)
          (if (not align)
              (setq width (max width (- (match-end 1) (match-beginning 1))))
            (seq-do-indexed (lambda (face i) (fate-lsp--describe-paint (1+ i) face)) faces)
            (put-text-property (match-beginning 2) (match-end 2)
                               'display (fate-lsp--describe-gap width))
            (put-text-property (pos-bol) (pos-eol) 'line-prefix "  ")))
        (forward-line)))
    (fate-lsp--describe-gap width)))

(defun fate-lsp--describe-features ()
  "Dress the lines that say who provides each feature."
  (let ((gap (fate-lsp--describe-rows "\\([a-z-]+\\)\\( +\\)\\(.*\\)" '(default default default))))
    (save-excursion
      (re-search-backward "^feature\\( +\\)provided")
      (put-text-property (match-beginning 1) (match-end 1) 'display gap)))
  (forward-line -1)
  (while (not (looking-at "feature "))
    (let ((mark (cond ((re-search-forward "no server$" (pos-eol) t) (propertize "  · " 'face 'shadow))
                      (t (propertize "  ✓ " 'face 'success)))))
      (put-text-property (pos-bol) (pos-eol) 'line-prefix mark)
      (if (string-search "✓" mark)
          (progn (beginning-of-line)
                 (while (re-search-forward "([a-z ]+)" (pos-eol) t)
                   (fate-lsp--describe-paint
                    0 (if (equal (match-string 0) "(disabled by config)") 'warning 'shadow))))
        (put-text-property (pos-bol) (pos-eol) 'face 'shadow)))
    (forward-line -1)))

(defun fate-lsp--describe-dress ()
  "Colour and align the report of the core in this buffer, and let it fold.
Only text properties: the text stays what the core sent, to copy or search."
  (goto-char (point-min))
  (when (looking-at "\\(.*/\\)\\(.*\\)")
    (fate-lsp--describe-paint 1 'shadow)
    (fate-lsp--describe-paint 2 'fate-lsp-describe-title))
  (forward-line)
  (let (log)
    (while (not (eobp))
      (cond
       ((looking-at "\\(--- \\)\\(.*?\\)\\(   (.*)\\| (last .*)\\|: none\\)?\n")
        (setq log (string-match-p " log\\'" (match-string 2)))
        (put-text-property (match-beginning 0) (match-end 0) 'face 'fate-lsp-describe-heading)
        (put-text-property (match-beginning 1) (match-end 1) 'display "")
        (fate-lsp--describe-paint 3 '(shadow fate-lsp-describe-heading))
        (let ((title (match-string 2)))
          (forward-line)
          (save-excursion
            (cond ((string-prefix-p "commands" title)
                   (fate-lsp--describe-rows "\\([^ \n]+\\)\\(   \\)\\(\".*\"\\)?\\(.*\\)"
                                            '(font-lock-constant-face default default shadow)))
                  ((string-prefix-p "settings" title)
                   (fate-lsp--describe-rows "\\(.+?\\)\\( = \\)\\(.*\\)\\(   \\[[^]\n]*\\]\\)$"
                                            '(font-lock-property-name-face default font-lock-string-face shadow)))))))
       (log
        (put-text-property (pos-bol) (pos-eol) 'face
                           (let ((case-fold-search nil))
                             (cond ((re-search-forward "\\_<ERROR\\_>" (pos-eol) t) 'error)
                                   ((re-search-forward "\\_<WARN\\(?:ING\\)?\\_>" (pos-eol) t) 'warning)
                                   (t 'shadow))))
        (forward-line))
       ((looking-at "feature +provided by\n")
        (put-text-property (match-beginning 0) (match-end 0) 'face 'fate-lsp-describe-heading)
        (forward-line)
        (save-excursion (fate-lsp--describe-features))
        (forward-line))
       (t
        (cond ((looking-at "server ") (fate-lsp--describe-server))
              ((looking-at "    root chosen by: ") (fate-lsp--describe-label "chosen by"))
              ((looking-at "    not handled (.*?): ") (fate-lsp--describe-label "not handled"))
              ((looking-at "    offered, not supported: ") (fate-lsp--describe-label "unsupported"))
              ((looking-at "    \\(adapter\\|says\\): ") (fate-lsp--describe-label (match-string 1)))
              ((looking-at "\\(language: \\)\\(.*\\)\\(   version: .*\\)")
               (fate-lsp--describe-paint 1 'shadow)
               (fate-lsp--describe-paint 3 'shadow))
              ((looking-at "\\(formatter: \\)\\(.*\\)")
               (fate-lsp--describe-paint 1 'shadow)
               (fate-lsp--describe-paint 2 'bold)))
        (forward-line)))))
  (setq-local outline-regexp "--- \\|feature +provided by$"
              outline-level (lambda () 1)
              outline-blank-line t
              outline-minor-mode-cycle t
              outline-minor-mode-use-buttons t)
  (outline-minor-mode 1))

(defun fate-lsp-describe ()
  "Show the servers, capabilities and server logs for the current buffer."
  (interactive)
  (unless fate-lsp-mode (user-error "fate-lsp-mode is not enabled here"))
  (apply #'fate-lsp--send :m "describe" :path fate-lsp--path
         (when-let* ((server (fate-lsp--formatter))) (list :formatter server))))

(defun fate-lsp-verify ()
  "Ask the core whether its copy of this buffer matches.  A debugging aid."
  (interactive)
  (fate-lsp--send :m "verify" :path fate-lsp--path
                  :text (save-restriction (widen) (buffer-substring-no-properties (point-min) (point-max)))))

(defun fate-lsp-reload-settings ()
  "Re-read the settings files and tell every server its settings changed.
Done automatically when a settings file is saved from Emacs."
  (interactive)
  (when (process-live-p fate-lsp--process)
    (fate-lsp--send :m "settings-changed")))

(defun fate-lsp--settings-file-saved ()
  (when (and buffer-file-name
             (string-match-p "/\\(?:\\.vscode/settings\\.json\\|fate-lsp/settings\\.json\\)\\'"
                             buffer-file-name))
    (fate-lsp-reload-settings)))

(add-hook 'after-save-hook #'fate-lsp--settings-file-saved)

(defun fate-lsp-restart ()
  "Restart the core and every language server."
  (interactive)
  (when (process-live-p fate-lsp--process) (delete-process fate-lsp--process))
  (setq fate-lsp--extensions 'unasked)
  (fate-lsp--ensure))

(defvar-keymap fate-lsp-mode-map
  :doc "Keymap of `fate-lsp-mode'.  Empty: fate-lsp binds no keys of its own here.")

;;;###autoload
(define-minor-mode fate-lsp-mode
  "Language server support that never blocks typing."
  :lighter nil
  (let ((hooks '((before-change-functions . fate-lsp--before-change)
                 (after-change-functions . fate-lsp--after-change)
                 (post-command-hook . fate-lsp--post-command)
                 (post-command-hook . fate-lsp--signature-post-command)
                 (pre-command-hook . fate-lsp--commit)
                 (before-save-hook . fate-lsp--format-before-save)
                 (after-save-hook . fate-lsp--saved)
                 (after-revert-hook . fate-lsp--open)
                 (kill-buffer-hook . fate-lsp--close)
                 (completion-at-point-functions . fate-lsp-completion-at-point)
                 ;; Added last, so asked first: the signature goes above the hover.
                 (eldoc-documentation-functions . fate-lsp-hover-eldoc)
                 (eldoc-documentation-functions . fate-lsp-signature-eldoc)
                 (xref-backend-functions . fate-lsp-xref-backend)
                 (flymake-diagnostic-functions . fate-lsp-flymake))))
    (cond
     ((not fate-lsp-mode)
      (pcase-dolist (`(,hook . ,fn) hooks) (remove-hook hook fn t))
      (fate-lsp--close)
      (fate-lsp-inlay-hints-mode -1)
      (fate-lsp-code-lens-mode -1)
      (fate-lsp-unfold-all)
      (fate-lsp-semantic-tokens-mode -1)
      (remove-overlays nil nil 'fate-lsp-tag t)
      (remove-overlays nil nil 'fate-lsp-hint t)
      (fate-lsp-highlight-mode -1)
      (when (eq imenu-create-index-function #'fate-lsp-imenu)
        (setq-local imenu-create-index-function fate-lsp--imenu-fallback))
      (when (eq (bound-and-true-p flycheck-checker) 'fate-lsp)
        (kill-local-variable 'flycheck-checker))
      (kill-local-variable 'eldoc-documentation-strategy)
      (kill-local-variable 'xref-show-xrefs-function)
      (kill-local-variable 'xref-show-definitions-function)
      (when fate-lsp--signature (fate-lsp--signature-hide))
      (setq fate-lsp--diagnostics nil fate-lsp--diagnostics-of nil fate-lsp--info nil fate-lsp--references nil
            fate-lsp--symbols nil fate-lsp--symbols-tick nil
            fate-lsp--symbols-pending nil fate-lsp--symbols-waiting nil)
      (fate-lsp--report-diagnostics))
     ((not buffer-file-name)
      (setq fate-lsp-mode nil)
      (message "fate-lsp: buffer is not visiting a file"))
     (t
      (setq fate-lsp--path (expand-file-name buffer-file-name))
      (puthash fate-lsp--path (current-buffer) fate-lsp--buffers)
      (pcase-dolist (`(,hook . ,fn) hooks) (add-hook hook fn nil t))
      ;; ElDoc's default stops at the first function that answers, which
      ;; would hide the signature behind the hover (or the reverse).
      (setq-local eldoc-documentation-strategy #'eldoc-documentation-compose-eagerly)
      ;; The panel of `fate-lsp-peek'; they hand on to the usual ones without it.
      (setq-local xref-show-xrefs-function #'fate-lsp--peek-show-xrefs
                  xref-show-definitions-function #'fate-lsp--peek-show-definitions)
      (unless (eq imenu-create-index-function #'fate-lsp-imenu)
        (setq fate-lsp--imenu-fallback imenu-create-index-function)
        (setq-local imenu-create-index-function #'fate-lsp-imenu))
      (if (process-live-p fate-lsp--process) (fate-lsp--open) (fate-lsp--ensure))
      (cond ((fate-lsp--use-flycheck-p)
             (require 'flycheck)
             (flycheck-add-mode 'fate-lsp major-mode)
             (setq-local flycheck-checker 'fate-lsp)
             (flycheck-mode 1))
            (t (flymake-mode 1)))))))

(defun fate-lsp--turn-on ()
  "Turn `fate-lsp-mode' on if a server is configured for the file of this buffer."
  (when-let* ((file buffer-file-name)
              ((not (file-remote-p file)))   ; servers run here and read local files
              (extension (file-name-extension file))
              ((member extension (fate-lsp--extensions))))
    (fate-lsp-mode)))

;;;###autoload
(define-globalized-minor-mode global-fate-lsp-mode fate-lsp-mode fate-lsp--turn-on
  :group 'fate-lsp)

(defun fate-lsp--ask (id question choices)
  "Ask QUESTION with CHOICES and send the core the answer to ask ID.
The core is always answered, with no choice when the user quits."
  (let (choice)
    (unwind-protect
        (setq choice (cl-position (completing-read (concat question (if (string-match-p "[.:?!]\\'" question) " " ": "))
                                                   choices nil t)
                                  choices :test #'equal))
      (fate-lsp--send :m "answer" :id id :choice (or choice :null)))))

(defun fate-lsp--ask-at-pause (id question choices &optional process)
  "Ask QUESTION like `fate-lsp--ask', once the user pauses.
A prompt must not open in the middle of a word, nor over another prompt.
ID and CHOICES are as there; PROCESS is the core that asked, by default
the one running.  A question of a core that is gone is dropped."
  (let ((process (or process fate-lsp--process))
        (idle (current-idle-time)))
    (when (and (eq process fate-lsp--process) (process-live-p process))
      (if (and idle (>= (float-time idle) 0.5) (not (active-minibuffer-window)))
          ;; Quitting the prompt must not quit what it opened over.
          (condition-case nil
              (fate-lsp--ask id question choices)
            (quit nil))
        (run-at-time 0.25 nil #'fate-lsp--ask-at-pause id question choices process)))))

(defun fate-lsp--show-text (title text language)
  "Show TEXT in a buffer named after TITLE, in the mode for LANGUAGE if any."
  (with-current-buffer (get-buffer-create (format "*fate-lsp: %s*" title))
    (let ((inhibit-read-only t)
          (mode (cl-find-if #'fboundp
                            (list (intern (concat language "-ts-mode")) (intern (concat language "-mode"))))))
      (erase-buffer)
      (insert text)
      (goto-char (point-min))
      ;; For the colours only: no hooks, so nothing tries to manage this buffer.
      (when (and mode (not (string-empty-p language)))
        (delay-mode-hooks (ignore-errors (funcall mode))))
      (view-mode 1))
    (display-buffer (current-buffer))))

;;;; Commands the servers offer

(defun fate-lsp--commands ()
  "The commands on offer in this buffer.
Each is a plist with :id, :title, :server and :needs."
  (append (plist-get fate-lsp--info :commands) nil))

(defun fate-lsp-run-command (id)
  "Run the server command ID in this buffer.
Interactively, choose among the commands this buffer's servers offer;
`fate-lsp-describe' lists them too.  Each is also a command of its own,
\\[execute-extended-command] fate-lsp/ID, and `fate-lsp-command' gives one to bind to a key."
  (interactive
   (let* ((commands (or (fate-lsp--commands) (user-error "fate-lsp: no server offers commands in this buffer")))
          (choices (mapcar (lambda (c)
                             (cons (if (equal (plist-get c :title) (plist-get c :id))
                                       (plist-get c :id)
                                     (format "%s (%s)" (plist-get c :title) (plist-get c :id)))
                                   (plist-get c :id)))
                           commands)))
     (list (cdr (assoc (completing-read "Run command: " choices nil t) choices)))))
  (let ((command (or (cl-find id (fate-lsp--commands) :key (lambda (c) (plist-get c :id)) :test #'equal)
                     (user-error "fate-lsp: no server offers the command `%s' in this buffer" id)))
        (region (use-region-p))
        request silence)
    (setq request
          (apply #'fate-lsp--request "execute-command"
           (lambda (_value failure)
             (cancel-timer silence)
             (message (if failure "fate-lsp: %s: %s" "fate-lsp: ran %s") (plist-get command :title) failure))
           :args (list :command id)
           (pcase (plist-get command :needs)
             ("position" (list :start (fate-lsp--pos (point))))
             ("range" (list :start (fate-lsp--pos (if region (region-beginning) (point)))
                            :end (fate-lsp--pos (if region (region-end) (point))))))))
    ;; Some servers never answer a command they did not like: say so.
    (setq silence
          (run-at-time fate-lsp-sync-timeout nil
                       (lambda ()
                         (remhash request fate-lsp--callbacks)
                         (message "fate-lsp: %s: no answer from %s after %ss (wrong arguments? see `fate-lsp-describe')"
                                  (plist-get command :title) (plist-get command :server) fate-lsp-sync-timeout))))))

(defun fate-lsp-command (id)
  "Return a command that runs the server command ID, to bind to a key:
  (keymap-set fate-lsp-mode-map \"C-c o\"
              (fate-lsp-command \"ruff.applyOrganizeImports\"))"
  (lambda () (interactive) (fate-lsp-run-command id)))

(defun fate-lsp--define-commands ()
  "Make each command this buffer offers runnable as `fate-lsp/ID'."
  (dolist (command (fate-lsp--commands))
    (let ((symbol (intern (concat "fate-lsp/" (plist-get command :id)))))
      (unless (fboundp symbol)
        (defalias symbol (fate-lsp-command (plist-get command :id))
          (format "Run the %s command `%s' in this buffer.\n%s"
                  (plist-get command :server) (plist-get command :id) (plist-get command :title)))))))

;;;###autoload (autoload 'fate-lsp-menu "fate-lsp-mode" nil t)
(transient-define-prefix fate-lsp-menu ()
  "What the servers of this buffer can do, by key.
What no server here provides is greyed out."
  [["Go to"
    ("D" "Definition" xref-find-definitions
     :inapt-if-not (lambda () (fate-lsp--feature-p "definition")))
    ("e" "Declaration" fate-lsp-find-declaration
     :inapt-if-not (lambda () (fate-lsp--feature-p "declaration")))
    ("t" "Type definition" fate-lsp-find-type-definition
     :inapt-if-not (lambda () (fate-lsp--feature-p "type-definition")))
    ("i" "Implementations" fate-lsp-find-implementation
     :inapt-if-not (lambda () (fate-lsp--feature-p "implementation")))
    ("R" "References" xref-find-references
     :inapt-if-not (lambda () (fate-lsp--feature-p "references")))
    ("<" "Callers" fate-lsp-incoming-calls
     :inapt-if-not (lambda () (fate-lsp--feature-p "call-hierarchy")))
    (">" "Callees" fate-lsp-outgoing-calls
     :inapt-if-not (lambda () (fate-lsp--feature-p "call-hierarchy")))
    ("^" "Supertypes" fate-lsp-supertypes
     :inapt-if-not (lambda () (fate-lsp--feature-p "type-hierarchy")))
    ("v" "Subtypes" fate-lsp-subtypes
     :inapt-if-not (lambda () (fate-lsp--feature-p "type-hierarchy")))
    ("w" "Symbol in the workspace" xref-find-apropos
     :inapt-if-not (lambda () (fate-lsp--feature-p "workspace-symbol")))
    ("u" "Link at point" fate-lsp-open-link
     :inapt-if-not (lambda () (fate-lsp--feature-p "document-link")))]
   ["Change"
    ("r" "Rename" fate-lsp-rename
     :inapt-if-not (lambda () (fate-lsp--feature-p "rename")))
    ("F" "Rename the file" fate-lsp-rename-file)
    ("x" "Code actions" fate-lsp-code-actions
     :inapt-if-not (lambda () (fate-lsp--feature-p "code-action")))
    ("f" "Format" fate-lsp-format-buffer
     :inapt-if-not (lambda () (fate-lsp--feature-p "formatting")))
    ("c" "Command of a server" fate-lsp-run-command
     :inapt-if-not fate-lsp--commands)
    ("l" "Code lens of the line" fate-lsp-run-code-lens
     :inapt-if-not (lambda () (fate-lsp--feature-p "code-lens")))]
   ["Look"
    ("o" "Documentation" fate-lsp-hover
     :inapt-if-not (lambda () (fate-lsp--feature-p "hover")))
    ("m" "Symbols of the file" imenu
     :inapt-if-not (lambda () (fate-lsp--feature-p "document-symbol")))
    ("z" "Fold or unfold" fate-lsp-fold-toggle
     :inapt-if-not (lambda () (fate-lsp--feature-p "folding-range")))
    ("+" "Expand the selection" fate-lsp-expand-selection :transient t
     :inapt-if-not (lambda () (fate-lsp--feature-p "selection-range")))
    ("-" "Shrink it" fate-lsp-shrink-selection :transient t
     :inapt-if-not (lambda () (fate-lsp--feature-p "selection-range")))
    ("s" "Servers" fate-lsp-describe)
    ("M-r" "Restart" fate-lsp-restart)]])

(provide 'fate-lsp-mode)
;;; fate-lsp-mode.el ends here
