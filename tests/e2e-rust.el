;;; e2e-rust.el --- every feature against rust-analyzer, in batch Emacs  -*- lexical-binding: t -*-

;; usage: E2E_FILE=/some/cargo/project/src/file.rs E2E_FN=some_method \
;;        emacs -Q --batch -L . -l tests/e2e-rust.el
;; E2E_FN names a method defined in E2E_FILE that is called at least once.
;; With E2E_INLINE_MOD=/project/src/x.rs, a file containing "mod tests {", the
;; "Extract module to file" action is run on it too; the file it creates is
;; removed again.
;; The file is edited in memory only and never saved.

(require 'fate-lsp-mode)
(require 'imenu)
(setq fate-lsp-server-path (expand-file-name "target/release/fate-lsp")
      fate-lsp-diagnostics-frontend 'flymake)

(defvar e2e-failures 0)
(defun e2e-wait (what predicate &optional seconds)
  (let ((end (+ (float-time) (or seconds 20))) value)
    (while (and (not (setq value (funcall predicate))) (< (float-time) end))
      (accept-process-output nil 0.05))
    (princ (format "%-5s %s\n" (if value "ok" "FAIL") what))
    (unless value (setq e2e-failures (1+ e2e-failures)))
    value))
(defmacro e2e-check (what form) `(e2e-wait ,what (lambda () ,form) 0))
(defun e2e-count (regexp)
  (save-excursion (goto-char (point-min)) (how-many regexp)))

(let* ((fn (getenv "E2E_FN"))
       (def (concat "fn " fn "("))
       hover sig)
  (switch-to-buffer (find-file-noselect (getenv "E2E_FILE")))
  (fate-lsp-mode 1)
  (e2e-wait "server ready, features reported" (lambda () (fate-lsp--feature-p "hover")) 120)
  ;; Wait for indexing: progress appears, then goes quiet.
  (e2e-wait "indexing starts" (lambda () (cl-some #'cdr fate-lsp--progress)) 60)
  (while (progn (accept-process-output nil 3) (cl-some #'cdr fate-lsp--progress)))
  (goto-char (point-min))
  (search-forward def)
  (backward-char 2)

  (fate-lsp-hover-eldoc (lambda (text &rest _) (setq hover text)))
  (e2e-wait "hover via eldoc" (lambda () (and hover (string-match-p fn hover))))
  (e2e-check "definition via xref"
             (xref-item-location (car (xref-backend-definitions 'fate-lsp nil))))
  (let ((refs (xref-backend-references 'fate-lsp nil)))
    (e2e-check (format "references via xref (%d)" (length refs)) (>= (length refs) 2)))
  (e2e-check "workspace symbols via xref apropos" (xref-backend-apropos 'fate-lsp fn))
  (e2e-check "imenu index" (funcall imenu-create-index-function))

  (save-excursion
    (goto-char (point-min))
    (search-forward (concat "." fn "("))
    (fate-lsp-signature-eldoc (lambda (text &rest _) (setq sig text)))
    (e2e-wait "signature help via eldoc" (lambda () (and sig (string-match-p fn sig)))))

  (fate-lsp-inlay-hints-mode 1)
  (fate-lsp--inlay-refresh)
  (e2e-wait "inlay hints" (lambda () (cl-some (lambda (o) (overlay-get o 'fate-lsp-inlay))
                                              (overlays-in (point-min) (point-max)))))

  (let ((before (e2e-count (concat "\\_<" fn "\\_>"))))
    (fate-lsp-rename "e2e_renamed")
    (e2e-wait (format "rename (%d places)" before)
              (lambda () (and (= 0 (e2e-count (concat "\\_<" fn "\\_>")))
                              (= before (e2e-count "\\_<e2e_renamed\\_>"))))))

  (goto-char (point-min))
  (search-forward "fn e2e_renamed(")
  (backward-char 2)
  (let ((before (e2e-count "^ */// ")))
    (cl-letf (((symbol-function 'completing-read)
               (lambda (_ choices &rest _)
                 (car (cl-find-if (lambda (c) (string-match-p "documentation" (car c))) choices)))))
      (fate-lsp-code-actions (point) (point)))
    (e2e-wait "code action (resolve, edit applied)" (lambda () (> (e2e-count "^ */// ") before))))

  (goto-char (point-max))
  (insert "\nfn   e2e_ugly( )   {  }\n")
  (accept-process-output nil 0.3)
  (fate-lsp-format-buffer)
  (e2e-wait "format buffer" (lambda () (> (e2e-count "^fn e2e_ugly() {}$") 0)))

  ;; Completion: type a prefix the way the command loop would.
  (goto-char (point-min))
  (search-forward "fn e2e_renamed(")
  (end-of-line)
  (insert "\n        let e2e_value = String::new();\n        e2e_value.pu")
  (let ((this-command 'self-insert-command)) (fate-lsp--post-command))
  (e2e-wait "completion arrives" (lambda () (cdr fate-lsp--completion)))
  (pcase (fate-lsp-completion-at-point)
    (`(,beg ,end ,table . ,props)
     (let ((all (completion-all-completions (buffer-substring beg end) table nil (- end beg)
                                            (completion-metadata "" table nil))))
       (when (consp all) (setcdr (last all) nil))
       (e2e-check (format "capf offers %S" (seq-take all 3)) (member "push_str" all))
       (e2e-check "fuzzy style narrows locally"
                  (let ((narrowed (completion-all-completions "pst" table nil 3)))
                    (when (consp narrowed) (setcdr (last narrowed) nil))
                    (and (equal narrowed '("push_str"))
                         (null (completion-all-completions "pux" table nil 3)))))
       (e2e-check "resolve gives documentation"
                  (when-let* ((buffer (funcall (plist-get props :company-doc-buffer)
                                               (car (member "push_str" all)))))
                    (> (buffer-size buffer) 20))))))

  (fate-lsp-verify)
  (e2e-wait "core text equals buffer after all edits"
            (lambda () (with-current-buffer "*Messages*"
                         (save-excursion (goto-char (point-min)) (search-forward "in sync:" nil t)))))
  (when (getenv "E2E_TRACE")
    (with-current-buffer " *fate-lsp stderr*" (write-region nil nil (getenv "E2E_TRACE"))))
  (set-buffer-modified-p nil)

  (when-let* ((file (getenv "E2E_INLINE_MOD"))
              (created (concat (file-name-sans-extension file) "/tests.rs")))
    (switch-to-buffer (find-file-noselect file))
    (fate-lsp-mode 1)
    (e2e-wait "second buffer ready" (lambda () (fate-lsp--feature-p "code-action")))
    (goto-char (point-min))
    (search-forward "mod tests {")
    (backward-char 4)
    (unwind-protect
        (progn
          (cl-letf (((symbol-function 'completing-read)
                     (lambda (_ choices &rest _)
                       (car (cl-find-if (lambda (c) (string-match-p "module to file" (car c))) choices)))))
            (fate-lsp-code-actions (point) (point)))
          (e2e-wait "code action that creates a file"
                    (lambda () (and (file-exists-p created)
                                    (save-excursion (goto-char (point-min))
                                                    (re-search-forward "^mod tests;" nil t)))))
          (e2e-check "new file has the module body"
                     (with-current-buffer (find-file-noselect created) (> (buffer-size) 20))))
      (when-let* ((buffer (get-file-buffer created)))
        (with-current-buffer buffer (set-buffer-modified-p nil) (kill-buffer)))
      (when (file-exists-p created) (delete-file created))
      (ignore-errors (delete-directory (file-name-directory created)))
      (set-buffer-modified-p nil)))
  (kill-emacs (min e2e-failures 1)))
