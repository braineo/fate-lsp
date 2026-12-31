;;; fate-lsp-mode.el --- LSP client that never blocks typing  -*- lexical-binding: t -*-

;; Package-Requires: ((emacs "29.1"))
;; Version: 0.1.0

;;; Commentary:

;; A thin client for the `fate-lsp' core.  Emacs only reports buffer events
;; and renders digested results; it never waits for a language server.
;;
;;   (add-hook 'rust-ts-mode-hook #'fate-lsp-mode)
;;
;; Completion goes through `completion-at-point-functions', diagnostics
;; through Flycheck when it is loaded and Flymake otherwise.  `M-x fate-lsp-describe' shows which server provides
;; which feature for the current buffer.

;;; Code:

(require 'cl-lib)
(require 'flymake)

(defgroup fate-lsp nil "LSP client that never blocks typing." :group 'tools)

(defcustom fate-lsp-server-path "fate-lsp"
  "The fate-lsp core executable."
  :type 'file)

(defcustom fate-lsp-config-file nil
  "User languages.toml overriding the built-in servers and languages, or nil."
  :type '(choice (const nil) file))

(defcustom fate-lsp-completion-commands
  '(self-insert-command delete-backward-char backward-delete-char-untabify)
  "Commands after which completions are requested."
  :type '(repeat symbol))

(defcustom fate-lsp-diagnostics-frontend 'auto
  "Where diagnostics are shown.
`auto' means Flycheck when it is loaded, Flymake otherwise."
  :type '(choice (const auto) (const flycheck) (const flymake)))

(defvar fate-lsp-completion-ready-hook '(fate-lsp--refresh-corfu)
  "Run in the buffer when fresh completion candidates have arrived.")

(defvar fate-lsp--process nil)
(defvar fate-lsp--pending "" "Output received from the core that does not yet end in a newline.")
(defvar fate-lsp--buffers (make-hash-table :test #'equal) "Path -> managed buffer.")
(defvar fate-lsp--progress nil "Alist of (SERVER . TEXT) for work in progress.")

(defvar corfu--index)
(defvar corfu--preselect)
(defvar fate-lsp-mode)
(defvar flycheck-checker)
(declare-function corfu-quit "ext:corfu")
(declare-function yas-minor-mode "ext:yasnippet")
(declare-function yas-expand-snippet "ext:yasnippet")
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
(defvar-local fate-lsp--diagnostics nil)
(defvar-local fate-lsp--report-fn nil)

;;;; Transport

(defun fate-lsp--send (&rest message)
  "Send MESSAGE, a plist, to the core.  Never waits for an answer."
  (fate-lsp--ensure)
  (process-send-string fate-lsp--process (concat (json-serialize message) "\n")))

(defun fate-lsp--ensure ()
  "Start the core if it is not running and reopen every managed buffer."
  (unless (process-live-p fate-lsp--process)
    (setq fate-lsp--pending "" fate-lsp--progress nil)
    (setq fate-lsp--process
          (make-process
           :name "fate-lsp" :noquery t :connection-type 'pipe :coding 'utf-8-unix
           :command `(,fate-lsp-server-path
                      ,@(when fate-lsp-config-file
                          (list "--config" (expand-file-name fate-lsp-config-file)))
                      ;; Servers are only told we take snippets if we can expand them.
                      ,@(when (or (featurep 'yasnippet) (locate-library "yasnippet"))
                          '("--snippets")))
           :stderr (get-buffer-create " *fate-lsp stderr*")
           :filter #'fate-lsp--filter
           :sentinel (lambda (_ event) (message "fate-lsp core: %s" (string-trim event)))))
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

(defun fate-lsp--dispatch (msg)
  (let ((buffer (gethash (plist-get msg :path) fate-lsp--buffers)))
    (pcase (plist-get msg :m)
      ("progress"
       (setf (alist-get (plist-get msg :server) fate-lsp--progress nil 'remove #'equal)
             (plist-get msg :text))
       (force-mode-line-update t))
      ("message"
       (message "fate-lsp: %s" (plist-get msg :text)))
      ((guard (not (buffer-live-p buffer))))
      ("buffer"
       (with-current-buffer buffer
         (setq fate-lsp--info msg)
         (force-mode-line-update)))
      ("completion"
       (with-current-buffer buffer (fate-lsp--completion-arrived msg)))
      ("diagnostics"
       (with-current-buffer buffer
         (setq fate-lsp--diagnostics (plist-get msg :items))
         (fate-lsp--report-diagnostics)))
      ("describe"
       (with-current-buffer (get-buffer-create "*fate-lsp*")
         (let ((inhibit-read-only t))
           (erase-buffer)
           (insert (plist-get msg :text))
           (goto-char (point-min)))
         (special-mode)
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

(defun fate-lsp--point (pos)
  "Return the buffer position of POS, a (LINE BYTE-COLUMN) list.
The result is clamped to that line."
  (save-excursion
    (save-restriction
      (widen)
      (goto-char (point-min))
      (forward-line (car pos))
      (min (or (byte-to-position (+ (position-bytes (point)) (cadr pos))) (point-max))
           (line-end-position)))))

;;;; Document sync

(defun fate-lsp--open ()
  "Send the whole buffer.
Also the recovery path whenever an edit cannot be described incrementally."
  (setq fate-lsp--version 0 fate-lsp--before nil fate-lsp--completion nil)
  (fate-lsp--send :m "open" :path fate-lsp--path
                  :text (save-restriction (widen) (buffer-substring-no-properties (point-min) (point-max)))))

(defun fate-lsp--before-change (beg end)
  (setq fate-lsp--before (list beg end (fate-lsp--pos beg) (fate-lsp--pos end))))

(defun fate-lsp--after-change (beg end old-length)
  (setq fate-lsp--changed t)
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
  (when fate-lsp--changed
    (setq fate-lsp--changed nil)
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
    (setq fate-lsp--completion
          (cons (copy-marker (fate-lsp--point (plist-get msg :start)))
                (mapcar (lambda (item)
                          (propertize (plist-get item :label) 'fate-lsp-item item))
                        (plist-get msg :items))))
    (when (eq (current-buffer) (window-buffer))
      (run-hooks 'fate-lsp-completion-ready-hook))))

(defun fate-lsp-completion-at-point ()
  "Offer the candidates already received.  Never asks the server, so never blocks."
  (pcase fate-lsp--completion
    ((and `(,start . ,candidates)
          (guard (and candidates
                      (<= start (point))
                      (string-match-p "\\`[[:alnum:]_]*\\'"
                                      (buffer-substring-no-properties start (point))))))
     (list (marker-position start) (point) candidates
           :exclusive 'no
           :annotation-function
           (lambda (c)
             (when-let* ((detail (plist-get (get-text-property 0 'fate-lsp-item c) :detail)))
               (concat " " detail)))
           :company-kind
           (lambda (c)
             (aref fate-lsp--kinds (min 25 (or (plist-get (get-text-property 0 'fate-lsp-item c) :kind) 0))))
           :exit-function
           (lambda (c status)
             (when-let* (((memq status '(finished exact)))
                         (item (get-text-property 0 'fate-lsp-item c))
                         (insert (plist-get item :insert)))
               (delete-region (- (point) (length c)) (point))
               (if (and (plist-get item :snippet) (require 'yasnippet nil t))
                   (progn (unless (bound-and-true-p yas-minor-mode) (yas-minor-mode 1))
                          (yas-expand-snippet insert))
                 (insert insert))))))))

(defun fate-lsp--refresh-corfu ()
  "Make Corfu's auto popup show the candidates that just arrived."
  (when-let* (((bound-and-true-p corfu-mode))
              ((bound-and-true-p corfu-auto))
              ;; Renamed between Corfu 1.x and 2.x.
              (show (cl-find-if #'fboundp '(corfu-auto--complete-deferred corfu--auto-complete-deferred))))
    ;; Leave the popup alone once the user has started choosing from it.
    (unless (and completion-in-region-mode (/= corfu--index corfu--preselect))
      (when completion-in-region-mode (corfu-quit))
      (funcall show))))

;;;; Diagnostics

;; Both backends only render what the core last sent; neither asks a server.

(defun fate-lsp--use-flycheck-p ()
  (pcase fate-lsp-diagnostics-frontend
    ('flycheck t)
    ('flymake nil)
    (_ (featurep 'flycheck))))

(defun fate-lsp--map-diagnostics (fn)
  "Call FN with (BEG END SEVERITY MESSAGE) for each diagnostic of this buffer."
  (mapcar (lambda (d)
            (let* ((beg (fate-lsp--point (plist-get d :start)))
                   (end (max (fate-lsp--point (plist-get d :end))
                             (min (1+ beg) (point-max)))))
              (funcall fn beg end (plist-get d :sev)
                       (if-let* ((src (plist-get d :src)))
                           (format "%s: %s" src (plist-get d :msg))
                         (plist-get d :msg)))))
          fate-lsp--diagnostics))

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

(defun fate-lsp--report-diagnostics ()
  (cond
   ((and (fate-lsp--use-flycheck-p) (bound-and-true-p flycheck-mode))
    (flycheck-buffer))
   (fate-lsp--report-fn
    (funcall fate-lsp--report-fn
             (fate-lsp--map-diagnostics
              (lambda (beg end sev msg)
                (flymake-make-diagnostic
                 (current-buffer) beg end
                 (pcase sev (1 :error) (2 :warning) (_ :note)) msg)))
             :region (cons (point-min) (point-max))))))

;;;; Mode

(defun fate-lsp--mode-line ()
  (let ((servers (plist-get fate-lsp--info :servers)))
    (concat " Fate"
            (if servers
                (format "[%s]" (mapconcat
                                (lambda (s)
                                  (let ((name (plist-get s :name)) (state (plist-get s :state)))
                                    (concat name
                                            (unless (equal state "ready") (concat ":" state))
                                            (when-let* ((text (alist-get name fate-lsp--progress nil nil #'equal)))
                                              (concat " " text)))))
                                servers " "))
              "[no server]"))))

(defun fate-lsp--close ()
  (when fate-lsp--path
    (remhash fate-lsp--path fate-lsp--buffers)
    (when (process-live-p fate-lsp--process)
      (fate-lsp--send :m "close" :path fate-lsp--path))))

(defun fate-lsp--saved ()
  (fate-lsp--send :m "save" :path fate-lsp--path))

(defun fate-lsp-describe ()
  "Show the servers, capabilities and server logs for the current buffer."
  (interactive)
  (unless fate-lsp-mode (user-error "fate-lsp-mode is not enabled here"))
  (fate-lsp--send :m "describe" :path fate-lsp--path))

(defun fate-lsp-verify ()
  "Ask the core whether its copy of this buffer matches.  A debugging aid."
  (interactive)
  (fate-lsp--send :m "verify" :path fate-lsp--path
                  :text (save-restriction (widen) (buffer-substring-no-properties (point-min) (point-max)))))

(defun fate-lsp-restart ()
  "Restart the core and every language server."
  (interactive)
  (when (process-live-p fate-lsp--process) (delete-process fate-lsp--process))
  (fate-lsp--ensure))

;;;###autoload
(define-minor-mode fate-lsp-mode
  "Language server support that never blocks typing."
  :lighter (:eval (fate-lsp--mode-line))
  (let ((hooks '((before-change-functions . fate-lsp--before-change)
                 (after-change-functions . fate-lsp--after-change)
                 (post-command-hook . fate-lsp--post-command)
                 (after-save-hook . fate-lsp--saved)
                 (after-revert-hook . fate-lsp--open)
                 (kill-buffer-hook . fate-lsp--close)
                 (completion-at-point-functions . fate-lsp-completion-at-point)
                 (flymake-diagnostic-functions . fate-lsp-flymake))))
    (cond
     ((not fate-lsp-mode)
      (pcase-dolist (`(,hook . ,fn) hooks) (remove-hook hook fn t))
      (fate-lsp--close)
      (when (eq (bound-and-true-p flycheck-checker) 'fate-lsp)
        (kill-local-variable 'flycheck-checker))
      (setq fate-lsp--diagnostics nil fate-lsp--info nil)
      (fate-lsp--report-diagnostics))
     ((not buffer-file-name)
      (setq fate-lsp-mode nil)
      (message "fate-lsp: buffer is not visiting a file"))
     (t
      (setq fate-lsp--path (expand-file-name buffer-file-name))
      (puthash fate-lsp--path (current-buffer) fate-lsp--buffers)
      (pcase-dolist (`(,hook . ,fn) hooks) (add-hook hook fn nil t))
      (if (process-live-p fate-lsp--process) (fate-lsp--open) (fate-lsp--ensure))
      (cond ((fate-lsp--use-flycheck-p)
             (require 'flycheck)
             (flycheck-add-mode 'fate-lsp major-mode)
             (setq-local flycheck-checker 'fate-lsp)
             (flycheck-mode 1))
            (t (flymake-mode 1)))))))

(provide 'fate-lsp-mode)
;;; fate-lsp-mode.el ends here
