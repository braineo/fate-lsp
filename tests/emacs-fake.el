;;; emacs-fake.el --- the Emacs client against tests/fake_server.py  -*- lexical-binding: t -*-

;; usage: cargo build --release && emacs -Q --batch -L . -l tests/emacs-fake.el
;; Needs python3; no real language server.  Works in a temporary directory.

(require 'fate-lsp-mode)
(require 'ert)

(defvar fake-dir (file-name-as-directory (make-temp-file "fate-lsp-emacs" t)))
(defvar fake-file (concat fake-dir "a.fake"))
(defconst fake-text "let żółw = 1;\nprint(żółw) // żółw\nlast line\n")

(defun fake-wait (predicate &optional seconds)
  (let ((end (+ (float-time) (or seconds 10))) value)
    (while (and (not (setq value (funcall predicate))) (< (float-time) end))
      (accept-process-output nil 0.02))
    value))

(defun fake-log (method)
  "Messages with METHOD that the fake server has received."
  (with-temp-buffer
    (insert-file-contents (concat fake-dir "server.log"))
    (let (found)
      (while (not (eobp))
        (let ((entry (json-parse-buffer :object-type 'plist :false-object :false)))
          (when (equal (plist-get (plist-get entry :msg) :method) method)
            (push (plist-get entry :msg) found)))
        (skip-chars-forward "\n"))
      (nreverse found))))

(defmacro fake-with-buffer (&rest body)
  "Run BODY in a fresh managed buffer on a file holding `fake-text'."
  (declare (indent 0))
  `(progn
     (write-region fake-text nil fake-file nil 'silent)
     (with-current-buffer (find-file-noselect fake-file)
       (unwind-protect
           (progn
             (switch-to-buffer (current-buffer))
             (fate-lsp-mode 1)
             (should (fake-wait (lambda () (fate-lsp--feature-p "hover"))))
             ,@body)
         (set-buffer-modified-p nil)
         (kill-buffer)))))

(let ((server (expand-file-name "tests/fake_server.py")))
  (write-region "" nil (concat fake-dir ".git") nil 'silent)
  (write-region (format "[server.fake]\ncommand = \"python3\"\nargs = [%S, \"fake\", \"utf-16\", %S]\n[server.fake.commands.\"fake.applyEdit\"]\ntitle = \"Insert a line\"\narguments = \"uri\"\n[server.other]\ncommand = \"python3\"\nargs = [%S, \"other\", \"utf-8\", %S]\n[server.rusty]\nadapter = \"rust-analyzer\"\ncommand = \"python3\"\nargs = [%S, \"rusty\", \"utf-8\", %S]\n[server.lint]\nadapter = \"eslint\"\ncommand = \"python3\"\nargs = [%S, \"lint\", \"utf-8\", %S]\n[[language]]\nname = \"adapted\"\nextensions = [\"adp\"]\nservers = [\"rusty\", \"lint\"]\n[[language]]\nname = \"fake\"\nextensions = [\"fake\"]\nservers = [\"fake\"]\n[[language]]\nname = \"pair\"\nextensions = [\"pair\"]\nservers = [\"fake\", \"other\"]\n"
                        server (concat fake-dir "server.log") server (concat fake-dir "server.log")
                        server (concat fake-dir "server.log") server (concat fake-dir "server.log"))
                nil (concat fake-dir "config.toml") nil 'silent)
  (setq fate-lsp-diagnostics-delay 0)   ; batch Emacs is never idle
  (setq fate-lsp-program (expand-file-name "target/release/fate-lsp")
        fate-lsp-config-file (concat fake-dir "config.toml")
        fate-lsp-diagnostics-frontend 'flymake
        treesit-auto-install-grammar nil ; a question nobody answers
        fate-lsp-format-on-save-timeout 10 ; a busy machine is not a failure
        make-backup-files nil auto-save-default nil create-lockfiles nil))

;; The configuration of the core says where the mode goes, not a list of modes.
(ert-deftest fake-global-mode-follows-the-configuration ()
  (let* ((on (lambda (name)
               (let ((file (concat fake-dir name)))
                 (write-region "text\n" nil file nil 'silent)
                 (with-current-buffer (find-file-noselect file)
                   (prog1 fate-lsp-mode (kill-buffer)))))))
    (unwind-protect
        (progn
          (setq fate-lsp--extensions 'unasked)
          (global-fate-lsp-mode 1)
          (should (funcall on "global.fake"))      ; the user's file
          (should (funcall on "global.py"))        ; built in
          (should-not (funcall on "global.txt"))
          (should-not (funcall on "fake"))
          (with-temp-buffer
            (let ((buffer-file-name "/ssh:nowhere:/a.fake")) (fate-lsp--turn-on))
            (should-not fate-lsp-mode))
          ;; Files open where the core cannot be asked, and it is asked once.
          (let ((fate-lsp-config-file (concat fake-dir "missing.toml")) (said 0))
            (setq fate-lsp--extensions 'unasked)
            (cl-letf (((symbol-function 'message)
                       (lambda (format &rest args)
                         (when (and format (string-search "missing.toml" (apply #'format format args)))
                           (cl-incf said)))))
              (should-not (funcall on "global.fake"))
              (should-not (funcall on "global.fake")))
            (should (= said 1))))
      (global-fate-lsp-mode -1)
      (setq fate-lsp--extensions 'unasked))))

;; The line found last is where the next one is counted from.
(ert-deftest fake-positions-are-the-same-in-any-order ()
  (random "positions")
  (with-temp-buffer
    (let ((expected (lambda (pos)
                      (save-excursion
                        (save-restriction
                          (widen)
                          (goto-char (point-min))
                          (forward-line (car pos))
                          (min (or (byte-to-position (+ (position-bytes (point)) (cadr pos))) (point-max))
                               (line-end-position)))))))
      (dotimes (n 300) (insert (format "%d %s\n" n (make-string (random 9) ?ż))))
      (insert "no newline at the end")
      (dotimes (round 2000)
        ;; Past the last line and the end of a line as well.
        (let ((pos (list (random 310) (random 30))))
          (should (= (fate-lsp--point pos) (funcall expected pos))))
        (pcase (random 20)
          (0 (goto-char (1+ (random (buffer-size)))) (insert "x\n\n"))
          (1 (goto-char (1+ (random (buffer-size)))) (delete-region (point) (min (point-max) (+ 9 (point)))))
          (2 (widen) (narrow-to-region (1+ (random 200)) (+ 300 (random 200))))
          (3 (widen)))))))

(ert-deftest fake-rename-asks-the-server-first ()
  (fake-with-buffer
    (goto-char (point-min))
    (forward-line 1)
    (search-forward "(żó")
    (let (offered)
      (cl-letf (((symbol-function 'read-string)
                 (lambda (_prompt initial &rest _) (setq offered initial) "turtle")))
        (fate-lsp-rename))
      (should (equal offered "żółw"))
      (should (fake-wait (lambda () (save-excursion (goto-char (point-min))
                                                    (search-forward "print(turtle)" nil t))))))
    ;; On punctuation the server refuses, and nothing is asked or sent.
    (goto-char (point-min))
    (search-forward "= ")
    (backward-char 2)
    (should-error (fate-lsp-rename "nope") :type 'user-error)
    (should (= 1 (length (fake-log "textDocument/rename"))))))

(ert-deftest fake-symbol-trail ()
  "The symbols around point come without waiting, and again after a change."
  (fake-with-buffer
    (let ((refreshed 0))
      (goto-char (point-min))
      (forward-line 1)
      ;; Whoever asks first, everyone who asked is told.
      (should-not (fate-lsp-symbol-trail))
      (should-not (fate-lsp-symbol-trail (lambda () (cl-incf refreshed))))
      (should (fake-wait (lambda () (= refreshed 1))))
      (should (equal (fate-lsp-symbol-trail)
                     `((:name "Outer" :kind "Class" :point 5)
                       (:name "inner" :kind "Method" :point ,(pos-bol)))))
      (goto-char (point-max))
      (should-not (fate-lsp-symbol-trail))
      (should (= 1 (length (fake-log "textDocument/documentSymbol"))))
      (insert "x")
      (fate-lsp-symbol-trail (lambda () (cl-incf refreshed)))
      (should (fake-wait (lambda () (= refreshed 2)))))))

(defun fake-type (text)
  "Insert TEXT as if typed, and wait for the candidates."
  (let ((id (1+ fate-lsp--completion-id)) (this-command 'self-insert-command))
    (insert text)
    (fate-lsp--post-command)
    (should (fake-wait (lambda () (and (= fate-lsp--completion-id id) (cdr fate-lsp--completion)))))
    (all-completions "" (nth 2 (fate-lsp-completion-at-point)))))

(ert-deftest fake-completion-inserts-or-replaces ()
  (fake-with-buffer
    (goto-char (point-min))
    (forward-line 2)
    ;; "pr" typed before "last": the word under point goes on.
    (let* ((found (fake-type "pr"))
           (print (car (member "print" found)))
           (exit (plist-get (nthcdr 3 (fate-lsp-completion-at-point)) :exit-function)))
      (should (equal found '("println" "print")))
      ;; Beside the candidate: what kind of thing it is.
      (should (equal (funcall (plist-get (nthcdr 3 (fate-lsp-completion-at-point)) :annotation-function) print)
                     "  Function"))
      (should-not (plist-get (nthcdr 3 (fate-lsp-completion-at-point)) :company-prefix-length))
      (insert "int")
      (funcall exit print 'finished)
      (should (looking-at-p "last line"))
      (let ((fate-lsp-completion-replace t))
        (funcall exit print 'finished))
      (should (looking-at-p " line")))))

(ert-deftest fake-completion-replaces-what-a-plain-edit-covers ()
  (fake-with-buffer
    (goto-char (point-min))
    (forward-line 2)
    (let* ((found (fake-type "po"))
           (exit (plist-get (nthcdr 3 (fate-lsp-completion-at-point)) :exit-function)))
      (should (equal found '("pop_item")))
      (insert "p_item")
      (funcall exit (car found) 'finished)
      (should (looking-at-p " line")))))

(ert-deftest fake-trigger-character-offers-candidates-without-a-prefix ()
  (fake-with-buffer
    (goto-char (point-max))
    (should (equal (fake-type "x.") '("pop_item" "println" "print")))
    ;; Popups that want some characters typed first are told not to wait.
    (should (eq t (plist-get (nthcdr 3 (fate-lsp-completion-at-point)) :company-prefix-length)))))

(ert-deftest fake-commit-character-accepts-the-chosen-candidate ()
  (fake-with-buffer
    (goto-char (point-max))
    (let* ((print (car (member "print" (fake-type "pr"))))
           (this-command 'self-insert-command)
           accepted)
      (cl-letf (((symbol-function 'fate-lsp--chosen-candidate) (lambda () print))
                ((symbol-function 'corfu-insert) (lambda () (setq accepted t))))
        (let ((last-command-event ?\;)) (fate-lsp--commit))
        (should-not accepted)           ; not one of this candidate's
        (let ((last-command-event ?\() (fate-lsp-commit-characters nil)) (fate-lsp--commit))
        (should-not accepted)           ; switched off
        (let ((last-command-event ?\()) (fate-lsp--commit))
        (should accepted)))))

(defvar corfu-mode)
(defvar corfu-auto)
(ert-deftest fake-candidates-reach-the-popup-when-they-arrive ()
  "Only after typing, and through what Corfu's own timer calls."
  (fake-with-buffer
    (let ((calls 0) (corfu-mode t) (corfu-auto t))
      (cl-letf (((symbol-function 'corfu-auto--complete-deferred) (lambda (&rest _) (cl-incf calls))))
        (let ((last-command 'next-line)) (fate-lsp--refresh-popup))
        (should (= calls 0))
        (let ((last-command 'self-insert-command)) (fate-lsp--refresh-popup))
        (should (= calls 1))))))

(ert-deftest fake-call-hierarchy-is-a-tree ()
  (fake-with-buffer
    (goto-char (point-min))
    (forward-line 1)
    (let ((lines (lambda ()
                   (with-current-buffer "*fate-lsp calls*"
                     (mapcar (lambda (l) (string-trim-right (replace-regexp-in-string "[▸▾]" "" l)))
                             (split-string (buffer-substring-no-properties (point-min) (point-max))
                                           "\n" t))))))
      (save-window-excursion
        (fate-lsp-incoming-calls)
        ;; One caller, with the two lines where it calls under its name.
        (should (equal (funcall lines)
                       '(" caller  a.fake 2" "    2  print(żółw) // żółw" "    3  last line")))
        (with-current-buffer "*fate-lsp calls*"
          (should (string-match-p "1 caller" (format "%s" header-line-format)))
          ;; Unfolded, the callers of the caller are under it; folded, they go.
          (goto-char (point-min))
          (forward-line 1)
          (fate-lsp-calls-toggle)
          (should (= (line-number-at-pos) 1))
          ;; The fake caller is called by itself: marked, and not unfolded again.
          (should (equal (nth 3 (funcall lines)) "  ↻ caller  a.fake 2"))
          (should (= (length (funcall lines)) 6))
          (fate-lsp-calls-toggle)
          (should (= (length (funcall lines)) 3))
          ;; RET on a line that calls goes to it.
          (forward-line 2)
          (fate-lsp-calls-visit)
          (should (equal (buffer-file-name (window-buffer)) fake-file))
          (should (= (line-number-at-pos (window-point)) 3)))
        (with-current-buffer "*fate-lsp calls*"
          (fate-lsp-calls-other-direction)
          (should (equal (funcall lines) '(" callee  a.fake 1" "    3  last line")))
          (should (string-match-p "1 callee" (format "%s" header-line-format))))
        (kill-buffer "*fate-lsp calls*")))))

(ert-deftest fake-type-hierarchy-is-the-same-tree ()
  (fake-with-buffer
    (goto-char (point-min))
    (forward-line 1)
    (let ((lines (lambda ()
                   (split-string (replace-regexp-in-string "[▸▾]" "" (buffer-substring-no-properties (point-min) (point-max)))
                                 "\n" t))))
      (save-window-excursion
        (fate-lsp-supertypes)
        (with-current-buffer "*fate-lsp calls*"
          (should (equal (funcall lines) '(" Above  a.fake 1" "    1  let żółw = 1;")))
          (should (string-match-p "derives from.*1 supertype" (format "%s" header-line-format)))
          (fate-lsp-calls-other-direction)
          (should (equal (car (funcall lines)) " Below  a.fake 1"))
          (should (string-match-p "2 subtypes" (format "%s" header-line-format))))
        (kill-buffer "*fate-lsp calls*")))))

(defun fake-lenses ()
  "What is shown above the lines, as (LINE . TEXT)."
  (sort (mapcar (lambda (o) (cons (line-number-at-pos (overlay-start o))
                                  (substring-no-properties (overlay-get o 'before-string))))
                (cl-remove-if-not (lambda (o) (overlay-get o 'fate-lsp-lens))
                                  (overlays-in (point-min) (point-max))))))

(ert-deftest fake-code-lenses-are-shown-and-run ()
  (fake-with-buffer
    (fate-lsp-code-lens-mode 1)
    (should (fake-wait #'fake-lenses))
    (should (equal (fake-lenses) '((1 . "1 reference | Insert\n") (3 . "says only\n"))))
    ;; The same text is not asked about again.
    (let ((asked (length (fake-log "textDocument/codeLens"))))
      (fate-lsp--idle)
      (should (= asked (length (fake-log "textDocument/codeLens")))))
    (goto-char (point-min))
    (forward-line 1)
    (should-error (fate-lsp-run-code-lens) :type 'user-error)
    (forward-line -1)
    (cl-letf (((symbol-function 'completing-read) (lambda (&rest _) "1 reference")))
      (fate-lsp-run-code-lens))
    (should (fake-wait (lambda () (= (line-number-at-pos) 2))))
    (goto-char (point-min))
    (cl-letf (((symbol-function 'completing-read) (lambda (&rest _) "Insert")))
      (fate-lsp-run-code-lens))
    (should (fake-wait (lambda () (string-prefix-p "inserted by fake\n" (buffer-string)))))
    (fate-lsp-code-lens-mode -1)
    (should-not (fake-lenses))))

(ert-deftest fake-the-buffer-on-screen-is-refreshed ()
  "A buffer shown without a command, as by emacsclient, is not yet current."
  (fake-with-buffer
    (fate-lsp-code-lens-mode 1)
    (should (fake-wait #'fake-lenses))
    (setq fate-lsp--lens-state nil)
    (remove-overlays nil nil 'fate-lsp-lens t)
    (with-temp-buffer (fate-lsp--idle))
    (should (fake-wait #'fake-lenses))))

(ert-deftest fake-blocks-are-folded ()
  (fake-with-buffer
    (let ((shown (lambda ()
                   (cl-loop for line from 1 to 3
                            for at = (progn (goto-char (point-min)) (forward-line (1- line)) (point))
                            unless (invisible-p at) collect line))))
      ;; The innermost block around the last line starts on the second.
      (goto-char (point-min))
      (forward-line 2)
      (forward-char 2)
      (fate-lsp-fold-toggle)
      (should (and (= (line-number-at-pos) 2) (eolp)))
      (save-excursion (should (equal (funcall shown) '(1 2))))
      (fate-lsp-fold-toggle)
      (save-excursion (should (equal (funcall shown) '(1 2 3))))
      (fate-lsp-fold-all)
      (should (= (line-number-at-pos) 1))
      (should (equal (funcall shown) '(1)))
      (fate-lsp-unfold-all)
      (should (equal (funcall shown) '(1 2 3))))))

(ert-deftest fake-selection-grows-and-shrinks ()
  (fake-with-buffer
    (let ((transient-mark-mode t) (last-command nil)
          (selected (lambda () (and (use-region-p) (buffer-substring-no-properties (region-beginning) (region-end))))))
      (goto-char (point-min))
      (forward-line 1)
      (search-forward "(żó")
      (let ((start (point)))
        (fate-lsp-expand-selection)
        (should (equal (funcall selected) "żółw"))
        (setq last-command 'fate-lsp-expand-selection)
        (fate-lsp-expand-selection)
        (should (equal (funcall selected) "print(żółw) // żółw"))
        (fate-lsp-expand-selection)     ; nothing larger
        (should (equal (funcall selected) "print(żółw) // żółw"))
        (setq last-command 'fate-lsp-shrink-selection)
        (fate-lsp-shrink-selection)
        (should (equal (funcall selected) "żółw"))
        (fate-lsp-shrink-selection)
        (should-not (funcall selected))
        (should (= (point) start))))))

(ert-deftest fake-link-at-point-is-opened ()
  (fake-with-buffer
    (let (opened)
      (goto-char (point-min))
      (insert "https://example.invalid/page\n")
      (goto-char 5)
      (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq opened url))))
        (fate-lsp-open-link)
        (should (fake-wait (lambda () (equal opened "https://example.invalid/page"))))))))

(ert-deftest fake-a-server-shows-a-file-without-taking-the-user-there ()
  (fake-with-buffer
    (let ((file (concat fake-dir "shown.txt")) (window (selected-window)) (buffer (current-buffer)))
      (write-region "one\ntwo\n" nil file nil 'silent)
      (save-window-excursion
        (fate-lsp--dispatch `(:m "goto" :places ((:path ,file :line 1 :col 0 :chars 0 :text "two")) :focus nil))
        (should (and (eq window (selected-window)) (eq buffer (window-buffer))))
        (should (get-buffer-window (get-file-buffer file))))
      (kill-buffer (get-file-buffer file)))))

(ert-deftest fake-format-while-typing ()
  (fake-with-buffer
    (let ((type (lambda (char command)
                  (insert char)
                  (let ((this-command command) (last-command-event (if (eql char ?\n) ?\r char)))
                    (fate-lsp--post-command)))))
      (goto-char (point-max))
      ;; Off, as in VS Code, until it is asked for.
      (funcall type ?\n 'newline)
      (let ((fate-lsp-format-on-type t))
        (funcall type ?x 'self-insert-command) ; not a character the server names
        (should (zerop (length (fake-log "textDocument/onTypeFormatting"))))
        (funcall type ?\n 'newline)
        (should (fake-wait (lambda () (string-suffix-p "x\n  " (buffer-string)))))
        (should (eobp))                 ; after the indentation
        ;; The answer for a text that has changed since is dropped.
        (funcall type ?} 'self-insert-command)
        (insert "y")
        (should (fake-wait (lambda () (zerop (hash-table-count fate-lsp--callbacks)))))
        (should (string-suffix-p "x\n  }y" (buffer-string)))))))

(ert-deftest fake-servers-edit-the-text-before-a-save ()
  (fake-with-buffer
    (goto-char (point-max))
    (insert "aTRIMb\n")
    (save-buffer)
    (should (string-suffix-p "\nab\n" (with-temp-buffer (insert-file-contents fake-file) (buffer-string))))
    (should-not (buffer-modified-p))))

(ert-deftest fake-file-is-renamed-with-the-servers ()
  (let ((new (concat fake-dir "new/renamed.fake")))
    (write-region fake-text nil fake-file nil 'silent)
    (with-current-buffer (find-file-noselect fake-file)
      (unwind-protect
          (progn
            (switch-to-buffer (current-buffer))
            (fate-lsp-mode 1)
            (should (fake-wait (lambda () (fate-lsp--feature-p "will-rename-files"))))
            (should-error (fate-lsp-rename-file (concat fake-dir "config.toml")) :type 'user-error)
            (fate-lsp-rename-file new)
            (should (and (file-exists-p new) (not (file-exists-p fake-file))))
            (should (equal buffer-file-name new))
            (should (string-prefix-p "// now renamed.fake\n" (buffer-string)))
            (should (fake-wait (lambda () (fake-log "workspace/didRenameFiles"))))
            (should (fake-wait (lambda () (fate-lsp--feature-p "hover")))))
        (set-buffer-modified-p nil)
        (kill-buffer)
        (delete-directory (concat fake-dir "new") t)))))

(ert-deftest fake-highlight-marks-occurrences ()
  (fake-with-buffer
    (fate-lsp-highlight-mode 1)
    (goto-char (point-min))
    (search-forward "żó")
    (fate-lsp--highlight-refresh)
    (should (fake-wait (lambda () (cl-some (lambda (o) (overlay-get o 'fate-lsp-highlight))
                                           (overlays-in (point-min) (point-max))))))
    (should (equal (sort (mapcar (lambda (o) (buffer-substring (overlay-start o) (overlay-end o)))
                                 (cl-remove-if-not (lambda (o) (overlay-get o 'fate-lsp-highlight))
                                                   (overlays-in (point-min) (point-max))))
                         #'string<)
                   '("żółw" "żółw" "żółw")))
    ;; Still on the same symbol: no second request.
    (forward-char 1)
    (fate-lsp--highlight-refresh)
    (accept-process-output nil 0.2)
    (should (= 1 (length (fake-log "textDocument/documentHighlight"))))
    (fate-lsp-highlight-mode -1)
    (should-not (cl-some (lambda (o) (overlay-get o 'fate-lsp-highlight))
                         (overlays-in (point-min) (point-max))))))

(ert-deftest fake-format-on-save ()
  (fake-with-buffer
    (let ((fate-lsp-format-on-save t))
      (goto-char (point-max))
      (insert "more\n")
      (save-buffer)
      (should (string-prefix-p "// formatted by fake\nlet" (buffer-string)))
      (should (equal (with-temp-buffer (insert-file-contents fake-file) (buffer-string))
                     (buffer-string)))
      ;; The server saw the formatted text arrive before the save.
      (should (fake-wait (lambda () (fake-log "textDocument/didSave"))))
      (should (string-prefix-p "// formatted by fake"
                               (plist-get (plist-get (car (fake-log "textDocument/didSave")) :params) :text))))
    ;; Off by default: saving formats nothing.
    (erase-buffer)
    (insert "plain\n")
    (save-buffer)
    (should (equal (buffer-string) "plain\n"))))

(ert-deftest fake-formatter-is-chosen-once ()
  (let ((file (concat fake-dir "b.pair")) (locals (concat fake-dir ".dir-locals.el")) (asked 0)
        (enable-local-variables :all))
    (write-region "text\n" nil file nil 'silent)
    (with-current-buffer (find-file-noselect file)
      (unwind-protect
          (cl-letf (((symbol-function 'completing-read)
                     (lambda (prompt choices &rest _)
                       (cl-incf asked)
                       (if (string-prefix-p "Format" prompt)
                           (progn (should (equal choices '("fake" "other"))) "other")
                         "this project"))))
            (switch-to-buffer (current-buffer))
            (fate-lsp-mode 1)
            (should (fake-wait (lambda () (and (fate-lsp--feature-p "formatting")
                                               (= 2 (length (plist-get fate-lsp--info :servers)))
                                               (cl-every (lambda (s) (equal (plist-get s :state) "ready"))
                                                         (plist-get fate-lsp--info :servers))))))
            (fate-lsp-format-buffer)
            (should (fake-wait (lambda () (progn (sit-for 0.01) (string-prefix-p "// formatted by other" (buffer-string))))))
            (should (= asked 2))        ; which server, and for which scope
            ;; Saved for the project in .dir-locals.el, nowhere else.
            (should (equal (with-temp-buffer (insert-file-contents locals) (read (current-buffer)))
                           '((nil . ((fate-lsp-formatters . ((fundamental-mode . "other"))))))))
            (should-not (default-value 'fate-lsp-formatters))
            (should-not (file-exists-p (concat fake-dir ".fate-lsp.json")))
            ;; Remembered: formatting again, here on save, asks nothing.
            (erase-buffer)
            (insert "again\n")
            (let ((fate-lsp-format-on-save t)) (save-buffer))
            (should (string-prefix-p "// formatted by other" (buffer-string)))
            (should (= asked 2))
            ;; A buffer opened later reads the choice from the file.
            (write-region "more\n" nil (concat fake-dir "c.pair") nil 'silent)
            (with-current-buffer (find-file-noselect (concat fake-dir "c.pair"))
              (should (equal (fate-lsp--formatter) "other"))
              (kill-buffer)))
        (set-buffer-modified-p nil)
        (kill-buffer)
        (delete-file locals)))))

(ert-deftest fake-formatter-for-all-projects ()
  (let ((file (concat fake-dir "d.pair")))
    (write-region "text\n" nil file nil 'silent)
    (with-current-buffer (find-file-noselect file)
      (unwind-protect
          (cl-letf (((symbol-function 'completing-read)
                     (lambda (prompt &rest _) (if (string-prefix-p "Format" prompt) "fake" "all my projects")))
                    ;; Never touch a real custom file from a test.
                    ((symbol-function 'customize-save-variable)
                     (lambda (variable value &rest _) (set-default variable value))))
            (switch-to-buffer (current-buffer))
            (fate-lsp-mode 1)
            (should (fake-wait (lambda () (= 2 (cl-count-if (lambda (s) (equal (plist-get s :state) "ready"))
                                                            (plist-get fate-lsp--info :servers))))))
            (fate-lsp-format-buffer)
            (should (fake-wait (lambda () (progn (sit-for 0.01) (string-prefix-p "// formatted by fake" (buffer-string))))))
            (should (equal (default-value 'fate-lsp-formatters) '((fundamental-mode . "fake"))))
            (should-not (file-exists-p (concat fake-dir ".dir-locals.el"))))
        (setq-default fate-lsp-formatters nil)
        (set-buffer-modified-p nil)
        (kill-buffer)))))

(ert-deftest fake-diagnostics-wait-until-typing-pauses ()
  (fake-with-buffer
    (let ((fate-lsp-diagnostics-delay 60) (shown 0))
      (cl-letf (((symbol-function 'fate-lsp--report-diagnostics) (lambda (_) (cl-incf shown))))
        (fate-lsp--diagnostics-arrived)
        (fate-lsp--diagnostics-arrived)
        (should (= shown 0))
        ;; One timer for the latest of them.
        (should (= 1 (cl-count (current-buffer) timer-idle-list :key (lambda (timer) (car (timer--args timer))))))
        (timer-event-handler fate-lsp--diagnostics-timer)
        (should (= shown 1))))))

(ert-deftest fake-semantic-tokens-colour-names-and-strike-deprecated ()
  (fake-with-buffer
    (fate-lsp-semantic-tokens-mode 1)
    ;; Asked once, however often the question comes up before the answer.
    (let ((asked 0))
      (cl-letf* ((send (symbol-function 'fate-lsp--send))
                 ((symbol-function 'fate-lsp--send)
                  (lambda (&rest m)
                    (when (equal (plist-get m :kind) "semantic-tokens") (cl-incf asked))
                    (apply send m))))
        (setq fate-lsp--tokens nil fate-lsp--tokens-asked nil)
        (fate-lsp--tokens-refresh)
        (fate-lsp--tokens-refresh)
        (should (= asked 1))))
    (should (fake-wait (lambda () fate-lsp--tokens)))
    (fate-lsp--tokens-fontify (point-min) (point-max))
    (let ((faces (lambda (text)
                   (goto-char (point-min))
                   (search-forward text)
                   (ensure-list (get-text-property (match-beginning 0) 'face)))))
      ;; Multibyte names are found by their byte columns.
      (should (memq 'font-lock-variable-use-face (funcall faces "żółw")))
      (should (memq 'font-lock-function-call-face (funcall faces "print")))
      (should (memq 'fate-lsp-deprecated (funcall faces "print")))
      (should-not (funcall faces "last"))
      ;; Text newer than the tokens is left to the major mode.
      (goto-char (point-max))
      (insert "more")
      (set-text-properties (point-min) (point-max) nil)
      (fate-lsp--tokens-fontify (point-min) (point-max))
      (should-not (funcall faces "print")))))

;; Only what a window shows, and as much again around it, costs Emacs anything.
(ert-deftest fake-semantic-tokens-of-the-lines-in-view-only ()
  (let ((fake-text (concat "MANY 5000\n" (mapconcat #'identity (make-list 5000 "abc") "\n") "\n"))
        (sizes nil) (drawn nil))
    (fake-with-buffer
      (let ((height (window-body-height))
            (coloured (lambda (line)
                        (goto-char (point-min))
                        (forward-line line)
                        (memq 'font-lock-function-call-face (ensure-list (get-text-property (point) 'face)))))
            (parts (lambda () (plist-get fate-lsp--tokens :parts))))
        (cl-letf* ((arrived (symbol-function 'fate-lsp--tokens-arrived))
                   ((symbol-function 'jit-lock-refontify)
                    (lambda (&optional beg end) (setq drawn (and beg (<= beg (window-start)) (>= end (window-end))))))
                   ;; Batch Emacs draws nothing, and takes all to be in view.
                   ((symbol-function 'window-end)
                    (lambda (&rest _) (save-excursion (goto-char (window-start)) (forward-line height) (point))))
                   ((symbol-function 'fate-lsp--tokens-arrived)
                    (lambda (state first last answer)
                      (push (/ (length (plist-get answer :data)) 5) sizes)
                      (funcall arrived state first last answer))))
          (fate-lsp-semantic-tokens-mode 1)
          (fate-lsp--tokens-refresh)
          (should (fake-wait (lambda () sizes)))
          (should drawn)
          (fate-lsp--tokens-fontify (point-min) (window-end nil t))
          (should (funcall coloured 1))
          ;; What is there is not asked for again.
          (goto-char (point-min))
          (fate-lsp--tokens-refresh)
          (should-not fate-lsp--tokens-asked)
          ;; Lines that come into view are asked for when they are drawn.
          (forward-line 3000)
          (recenter)
          (fate-lsp--tokens-fontify (window-start) (window-end nil t))
          (setq drawn nil)
          (should (fake-wait (lambda () drawn)))
          (should (cdr sizes))
          (fate-lsp--tokens-fontify (window-start) (window-end nil t))
          (should (funcall coloured 3000))
          (should (= 2 (length (funcall parts))))
          (should (cl-every (lambda (size) (<= 1 size (* 4 height))) sizes))
          ;; Other text: what was there is of no use.
          (goto-char (point-min))
          (forward-line 3000)
          (insert "x")
          (fate-lsp--tokens-refresh)
          (should (fake-wait (lambda () (cddr sizes))))
          (should (= 1 (length (funcall parts)))))))))

(ert-deftest fake-unnecessary-code-is-faded ()
  (fake-with-buffer
    (setq fate-lsp--diagnostics '((:start (0 4) :end (0 11) :sev 2 :msg "unused" :tags (1))))
    (fate-lsp--draw-tags (point-min) (point-max) fate-lsp--diagnostics)
    (should (equal (mapcar (lambda (o) (list (overlay-start o) (overlay-end o) (overlay-get o 'face)))
                           (overlays-in (point-min) (point-max)))
                   '((5 9 fate-lsp-unnecessary))))))

;; A server's question waits for a pause and for the minibuffer to be free.
(ert-deftest fake-question-from-a-server ()
  (fake-with-buffer
    (goto-char (point-min))
    (insert "QUESTION\n")
    (let (idle busy prompts answer (reply (lambda (choices) (cadr choices))))
      (cl-letf (((symbol-function 'current-idle-time) (lambda () idle))
                ((symbol-function 'active-minibuffer-window) (lambda () busy))
                ((symbol-function 'completing-read)
                 (lambda (prompt choices &rest _) (push prompt prompts) (funcall reply choices))))
        (cl-flet ((hover ()
                    (setq answer nil)
                    (goto-char (point-min))
                    (fate-lsp--request "hover" (lambda (value _error) (setq answer value))
                                       :start (fate-lsp--pos (point)))))
          (hover)
          (fake-wait #'ignore 0.6)
          (should-not prompts)          ; typing
          (setq idle (seconds-to-time 1) busy t)
          (fake-wait #'ignore 0.6)
          (should-not prompts)          ; another prompt is open
          (setq busy nil)
          (should (fake-wait (lambda () answer)))
          (should (equal prompts '("fake: Restart? ")))
          (should (equal (json-parse-string answer :object-type 'plist) '(:title "No")))
          ;; Quitting is an answer too.
          (setq reply (lambda (_) (signal 'quit nil)))
          (hover)
          (should (fake-wait (lambda () answer)))
          (should (equal answer "null")))))))

(ert-deftest fake-details-of-a-candidate-are-asked-for-once ()
  (fake-with-buffer
    (let ((asked 0) answers)
      (cl-letf* ((send (symbol-function 'fate-lsp--send))
                 ((symbol-function 'fate-lsp--send)
                  (lambda (&rest m)
                    (when (equal (plist-get m :kind) "completion-item-resolve") (cl-incf asked))
                    (apply send m))))
        ;; Before the candidate is inserted, and again once it is.
        (fate-lsp--resolve "print" #'ignore)
        (fate-lsp--resolve "print" (lambda (details) (push details answers))))
      (should (= asked 1))
      (should (fake-wait (lambda () answers)))
      (should-not fate-lsp--resolving))))

(ert-deftest fake-save-runs-code-actions ()
  (fake-with-buffer
    (let ((fate-lsp-code-actions-on-save '("source.organizeImports")))
      (goto-char (point-max))
      (insert "more\n")
      (save-buffer)
      (should (string-prefix-p "// organized by fake\nlet" (buffer-string)))
      (should (equal (with-temp-buffer (insert-file-contents fake-file) (buffer-string))
                     (buffer-string))))))

(ert-deftest fake-line-with-a-quick-fix-is-marked ()
  (fake-with-buffer
    (cl-letf (((symbol-function 'display-graphic-p) (lambda (&rest _) t))
              ((symbol-function 'window-buffer) (lambda (&rest _) (current-buffer))))
      (let ((marks (lambda () (seq-filter (lambda (o) (overlay-get o 'fate-lsp-hint))
                                          (overlays-in (point-min) (point-max))))))
        ;; No diagnostic on the line: servers are not asked.
        (goto-char (point-min))
        (fate-lsp--hint-refresh)
        (should-not (fake-log "textDocument/codeAction"))
        (setq fate-lsp--diagnostics '((:start (0 4) :end (0 11) :sev 2 :msg "unused")))
        (fate-lsp--hint-refresh)
        (should (fake-wait marks))
        (should (= (overlay-start (car (funcall marks))) (point-min)))
        ;; Elsewhere, the mark goes.
        (forward-line 1)
        (fate-lsp--hint-refresh)
        (should-not (funcall marks))))))

(ert-deftest fake-menu-greys-out-what-no-server-provides ()
  (fake-with-buffer
    (let ((keys '("D" "e" "t" "i" "R" "<" ">" "^" "v" "w" "u" "r" "F" "x" "f" "c" "l" "o" "m" "z" "+" "-" "s" "M-r")) apt)
      (dolist (key keys)
        (let* ((spec (transient-get-suffix 'fate-lsp-menu key))
               (plist (cdr spec))
               (pred (plist-get plist :inapt-if-not)))
          (should (commandp (plist-get plist :command)))
          (when (or (not pred) (funcall pred)) (push key apt))))
      ;; What the fake server has is offered, what it lacks is not.
      (should (member "<" apt))
      (should (member "r" apt))
      (should-not (fate-lsp--feature-p "declaration"))
      (should-not (member "e" apt))
      (let ((fate-lsp--info nil))
        (should-not (funcall (plist-get (cdr (transient-get-suffix 'fate-lsp-menu "D")) :inapt-if-not)))))))

(ert-deftest fake-references-are-shown-when-they-arrive ()
  "Emacs goes on meanwhile; nothing is shown for a question taken back."
  (fake-with-buffer
    (let ((hold (concat fake-dir "server.log.hold"))
          (xref-prompt-for-identifier nil)
          (xref-backend-functions (list (lambda () 'fate-lsp)))
          panel listed)
      (cl-letf (((symbol-function 'fate-lsp--peek-p) (lambda () t))
                ((symbol-function 'fate-lsp--peek-open) (lambda (items _alist noun) (setq panel (list noun (length items)))))
                ((symbol-function 'xref--show-xref-buffer) (lambda (fetcher _alist) (setq listed (length (funcall fetcher))))))
        (cl-flet ((ask ()
                    (setq panel nil listed nil)
                    (write-region "" nil hold nil 'silent)
                    (goto-char (point-min))
                    (forward-char 4)
                    (let ((start (float-time)))
                      (call-interactively #'xref-find-references)
                      (should (< (- (float-time) start) (/ fate-lsp-sync-timeout 2.0))))
                    (should fate-lsp--references)
                    (should-not panel))
                  (answer () (delete-file hold))
                  (settle () (fake-wait (lambda () nil) 0.4)))
          (unwind-protect
              (progn
                ;; Point is still there: the panel.
                (ask) (answer)
                (should (fake-wait (lambda () panel)))
                (should (equal panel '("references" 2)))
                (should-not listed)
                ;; Point has moved: a list, which takes no keys.
                (ask) (forward-line 1) (answer)
                (should (fake-wait (lambda () listed)))
                (should (= listed 2))
                (should-not panel)
                ;; C-g and an edit take the question back.
                (ask)
                (let ((this-command 'keyboard-quit)) (fate-lsp--post-command))
                (answer) (settle)
                (should-not (or panel listed fate-lsp--references))
                (ask) (insert "x")
                (should-not fate-lsp--references) ; at once: the answer may be on its way
                (answer) (settle)
                (should-not (or panel listed fate-lsp--references))
                ;; Asked twice, shown once.
                (ask) (ask) (answer)
                (should (fake-wait (lambda () panel))))
            (ignore-errors (delete-file hold))))))))

(ert-deftest fake-a-part-of-the-diagnostics-replaces-those-lines-only ()
  (let ((fake-text (mapconcat (lambda (n) (format "line %d of them\n" n)) (number-sequence 0 99) "")))
    (fake-with-buffer
      (let* ((fate-lsp-diagnostics-delay 0)
             (make (lambda (text &rest places)
                     (mapcar (pcase-lambda (`(,l ,c ,l2 ,c2 . ,tags))
                               (list :start (list l c) :end (list l2 c2) :sev 1 :msg text :tags tags))
                             places)))
             (arrive (lambda (lines &rest changed)
                       (fate-lsp--dispatch (list :m "diagnostics" :path fate-lsp--path :version fate-lsp--version
                                               :lines lines :changed changed))))
             (shown (lambda ()
                      (sort (mapcar (lambda (d) (format "%d %s" (1- (line-number-at-pos (flymake-diagnostic-beg d)))
                                                        (flymake-diagnostic-text d)))
                                    (flymake-diagnostics)))))
             (faded (lambda () (cl-count-if (lambda (o) (overlay-get o 'fate-lsp-tag))
                                            (overlays-in (point-min) (point-max))))))
        ;; One that reaches into the next part, one that ends where it begins.
        (funcall arrive nil (list "a" (funcall make "old" '(10 0 10 4 1) '(48 0 52 3 1) '(49 0 50 0) '(60 0 60 4 1)))
                 (list "b" (funcall make "b" '(70 0 70 4))))
        (should (equal (funcall shown) '("10 old" "48 old" "49 old" "60 old" "70 b")))
        (should (= (funcall faded) 3))
        (funcall arrive '(50 4294967295) (list "a" (funcall make "new" '(50 0 50 4) '(61 0 61 4))))
        (should (equal (funcall shown) '("10 old" "48 old" "49 old" "50 new" "61 new" "70 b")))
        (should (= (funcall faded) 2))
        (funcall arrive '(0 50) (list "a" nil))
        (should (equal (funcall shown) '("50 new" "61 new" "70 b")))
        (should (= (funcall faded) 0))
        (should (= (length fate-lsp--diagnostics) 3))))))

;; The limit is far above what it takes, some hundredths of a second, and far
;; below what it took when each place was counted from the top: many seconds.
(ert-deftest fake-thousands-of-results-do-not-stop-emacs ()
  "Diagnostics arriving while someone types, and references, in a large file."
  (let ((fake-text (mapconcat (lambda (n) (format "let żółw%d = 1;\n" n)) (number-sequence 1 50000) ""))
        (count 3000) (limit 1.0) (longest 0) (rows 0)
        last timer shown)
    (fake-with-buffer
      (cl-flet ((diagnostics () (cl-count-if (lambda (d) (string-match-p "line [0-9]" (flymake-diagnostic-text d)))
                                             (flymake-diagnostics)))
                (measure () (setq longest 0 last (float-time))))
        (unwind-protect
            (progn
              (setq timer (run-at-time 0 0.005 (lambda ()
                                                 (let ((now (float-time)))
                                                   (setq longest (max longest (- now (or last now))) last now)))))
              ;; Typing at the end of the file, each key bringing all of them again.
              (goto-char (point-min))
              (insert (format "MANY %d\n" count))
              (goto-char (point-max))
              (measure)
              (dotimes (_ 20)
                (insert "x")
                (fake-wait #'ignore 0.05))
              (should (fake-wait (lambda () (= (diagnostics) count)) 30))
              (message "Longest stop with %d diagnostics: %.0f ms" count (* 1000 longest))
              (should (< longest limit))
              ;; They are where the server said.
              (dolist (d (last (flymake-diagnostics) 5))
                (should (string-suffix-p (format "line %d" (1- (line-number-at-pos (flymake-diagnostic-beg d))))
                                         (flymake-diagnostic-text d))))
              ;; The panel makes the rows in view, not one for each place.
              (goto-char (point-min))
              (forward-line 1)
              (forward-char 5)
              (let ((fate-lsp--posframe t)
                    (xref-prompt-for-identifier nil)
                    (xref-backend-functions (list (lambda () 'fate-lsp)))
                    (row (symbol-function 'fate-lsp--peek-item-row)))
                (cl-letf (((symbol-function 'fate-lsp--peek-p) (lambda () t))
                          ((symbol-function 'posframe-show)
                           (lambda (_buffer &rest keys) (setq shown (plist-get keys :string))))
                          ((symbol-function 'posframe-hide) #'ignore)
                          ((symbol-function 'set-transient-map) #'ignore)
                          ((symbol-function 'fate-lsp--peek-item-row)
                           (lambda (item) (cl-incf rows) (funcall row item))))
                  (measure)
                  (call-interactively #'xref-find-references)
                  (should (fake-wait (lambda () shown) 30))
                  (fake-wait #'ignore 0.05)
                  (should (string-match-p (format "1 of %d references" count) shown))
                  (message "Longest stop with %d references: %.0f ms, %d rows made" count (* 1000 longest) rows)
                  (should (< longest limit))
                  (should (<= rows (* 2 fate-lsp--peek-rows)))
                  (fate-lsp--peek-close))))
          (cancel-timer timer))))))

(ert-deftest fake-peek-shows-places-and-goes-to-the-chosen-one ()
  (fake-with-buffer
    (let ((fate-lsp--posframe t) shown hidden
          (other (expand-file-name "other.fake" (file-name-directory fake-file))))
      (write-region "first\nsecond żółw here\nthird\n" nil other nil 'silent)
      (cl-letf (((symbol-function 'display-graphic-p) (lambda (&rest _) t))
                ((symbol-function 'posframe-show)
                 (lambda (_buffer &rest keys) (setq shown (plist-get keys :string))))
                ((symbol-function 'posframe-hide) (lambda (&rest _) (setq hidden t)))
                ((symbol-function 'set-transient-map) #'ignore))
        (let ((items (list (xref-make "żółw here" (xref-make-file-location other 2 7))
                           (xref-make "let żółw = 1;" (xref-make-file-location fake-file 1 4))
                           (xref-make "third" (xref-make-file-location other 3 0)))))
          ;; One definition is gone to; several open the panel.
          (fate-lsp--peek-show-definitions (lambda () (list (car items))) nil)
          (should-not fate-lsp--peek)
          (should (equal (buffer-file-name) other))
          (find-file fake-file)
          ;; Only what was asked for as definitions or references.
          (cl-letf (((default-value 'xref-show-xrefs-function) #'ignore))
            (fate-lsp--peek-show-xrefs (lambda () items) nil))
          (should-not fate-lsp--peek)
          (setq fate-lsp--peek-noun "references")
          (fate-lsp--peek-show-xrefs (lambda () items) nil)
          ;; The places of a file together, the source of the first beside them.
          (should (equal (mapcar (lambda (i) (xref-file-location-line (xref-item-location i)))
                                 (plist-get fate-lsp--peek :items))
                         '(2 3 1)))
          (should (string-match-p "1 of 3 references" shown))
          (should (string-match-p "   2 second żółw here" shown))
          (should (string-match-p "^ other.fake " shown))
          (should (string-match-p "▾ other.fake 2 " shown))
          (let ((at (string-match "żółw here" shown)))
            (should (memq 'fate-lsp-peek-match (ensure-list (get-text-property at 'face shown)))))
          (fate-lsp-peek-next 2)
          (should (string-match-p "3 of 3 references" shown))
          (should (string-match-p "   1 let żółw = 1;" shown))
          (fate-lsp-peek-previous)
          (fate-lsp-peek-visit)
          (should hidden)
          (should-not fate-lsp--peek)
          (should (equal (buffer-file-name) other))
          (should (= (line-number-at-pos) 3))
          (kill-buffer))))))

(ert-deftest fake-snippets-become-tempel-templates ()
  (let ((one 'fate-lsp-field-1) (two 'fate-lsp-field-2))
    (should (equal (fate-lsp--snippet-template "total(${1:a}, ${2:b})$0" "")
                   `("total(" (p "a" ,one) ", " (p "b" ,two) ")" q)))
    ;; Lines take the indentation of the line the snippet goes in; a stop
    ;; met twice repeats the first; a choice is its first option.
    (should (equal (fate-lsp--snippet-template "for $1 in ${2|xs,ys|} {\n\t$0\n}// $1" "  ")
                   `("for " (p "" ,one) " in " (p "xs" ,two) " {\n  \t" q "\n  }// " ,one)))
    ;; Escapes, a default with a stop inside, variables, and a lone dollar.
    (should (equal (fate-lsp--snippet-template "a\\$b\\}${1:x${2:y}z}${TM_FILENAME}${FOO:bar} $ }" "")
                   `("a$b}" (p "xyz" ,one) "bar $ }")))))

(ert-deftest fake-signature-popup-opens-follows-and-leaves ()
  (fake-with-buffer
    (let ((fate-lsp--posframe t) (fate-lsp-signature-popup t) shown hidden)
      (cl-letf (((symbol-function 'display-graphic-p) (lambda (&rest _) t))
                ((symbol-function 'posframe-show)
                 (lambda (_buffer &rest keys) (setq shown (substring-no-properties (plist-get keys :string)))))
                ((symbol-function 'posframe-hide) (lambda (&rest _) (setq hidden t))))
        ;; ElDoc leaves the signature to the popup.
        (should-not (fate-lsp-signature-eldoc #'ignore))
        (goto-char (point-min))
        (forward-line 1)
        (search-forward "print(")
        ;; Moving there opens nothing; typing the parenthesis does.
        (let ((this-command 'forward-char)) (fate-lsp--signature-post-command))
        (let ((this-command 'self-insert-command)) (fate-lsp--signature-post-command))
        (should (fake-wait (lambda () shown)))
        (should (equal shown "2/2  print(what: str)\n\nthe text\n\nPrints it."))
        (should fate-lsp--signature-several)
        (fate-lsp-signature-next)
        (should (equal shown "1/2  print()"))
        ;; Past the closing parenthesis the server has no signature: it goes.
        (search-forward ")")
        (let ((this-command 'forward-char)) (fate-lsp--signature-post-command))
        (should (fake-wait (lambda () hidden)))
        (should-not fate-lsp--signature)
        (should-not fate-lsp--signature-several)))))

(ert-deftest fake-documentation-is-shown-on-request-not-by-eldoc ()
  (fake-with-buffer
    (should-not (fate-lsp-hover-eldoc #'ignore))
    (fate-lsp-hover)
    (should (fake-wait (lambda () (get-buffer "*fate-lsp: documentation*"))))
    (with-current-buffer "*fate-lsp: documentation*"
      (should (> (buffer-size) 0))
      (kill-buffer))))

(ert-deftest fake-eldoc-shows-signature-and-hover ()
  (fake-with-buffer
    (should (eq eldoc-documentation-strategy #'eldoc-documentation-compose-eagerly))
    (should (equal (seq-take eldoc-documentation-functions 2)
                   '(fate-lsp-signature-eldoc fate-lsp-hover-eldoc)))))

(ert-deftest fake-core-is-downloaded-and-checked ()
  "The core comes from a release directory, and a wrong checksum is refused."
  (let* ((release (file-name-as-directory (make-temp-file "fate-lsp-release" t)))
         (fate-lsp--directory (file-name-as-directory (make-temp-file "fate-lsp-package" t)))
         (fate-lsp-program-url (concat "file://" (directory-file-name release)))
         (fate-lsp-program nil)
         (asset (expand-file-name (fate-lsp--program-asset)
                                  (concat release "v" fate-lsp-program-version "/"))))
    (make-directory (file-name-directory asset) t)
    (write-region "#!/bin/sh\n" nil asset nil 'silent)
    (write-region (concat (secure-hash 'sha256 "#!/bin/sh\n") "  x\n") nil (concat asset ".sha256") nil 'silent)
    ;; Nothing there yet, and nobody to ask in batch.
    (should-error (fate-lsp--program) :type 'user-error)
    ;; The names from before 0.4.0 are the same settings and command.
    (let ((fate-lsp-server-path "/old/name"))
      (should (equal (fate-lsp--program) "/old/name")))
    (should (equal fate-lsp-server-url fate-lsp-program-url))
    (should (eq (symbol-function 'fate-lsp-download-server) 'fate-lsp-download-program))
    (should (equal (fate-lsp-download-program) (fate-lsp--program-file)))
    (should (file-executable-p (fate-lsp--program-file)))
    (should (equal (fate-lsp--program) (fate-lsp--program-file)))
    ;; A file that is not what the checksum names is not installed.
    (delete-file (fate-lsp--program-file))
    (write-region "tampered" nil asset nil 'silent)
    (should-error (fate-lsp-download-program))
    (should-not (file-exists-p (fate-lsp--program-file)))
    ;; A path the user set wins, whatever is in the package.
    (let ((fate-lsp-program "/somewhere/else"))
      (should (equal (fate-lsp--program) "/somewhere/else")))))

(ert-deftest fake-mode-has-a-keymap ()
  "The map the manual tells users to bind keys in exists and is the mode's."
  (should (keymapp fate-lsp-mode-map))
  (should (eq fate-lsp-mode-map (alist-get 'fate-lsp-mode minor-mode-map-alist))))

(ert-deftest fake-commands-are-offered-and-run ()
  (with-current-buffer (find-file-noselect fake-file)
    (unwind-protect
        (progn
          (fate-lsp-mode 1)
          (should (fake-wait (lambda () (fate-lsp--commands))))
          (should (equal (mapcar (lambda (c) (plist-get c :id)) (fate-lsp--commands)) '("fake.applyEdit" "fake.crash" "fake.silent")))
          ;; Chosen by title from the list.
          (cl-letf (((symbol-function 'completing-read)
                     (lambda (_prompt choices &rest _) (car (all-completions "Insert a line" choices)))))
            (call-interactively #'fate-lsp-run-command))
          (should (fake-wait (lambda () (string-prefix-p "inserted by fake\n" (buffer-string)))))
          ;; As a command of its own, and as one made for a key.
          (should (commandp 'fate-lsp/fake.applyEdit))
          (call-interactively 'fate-lsp/fake.applyEdit)
          (should (fake-wait (lambda () (string-prefix-p "inserted by fake\ninserted by fake\n" (buffer-string)))))
          ;; A server that never answers: the user is told, not left waiting.
          (let ((fate-lsp-sync-timeout 0.2) said)
            (cl-letf (((symbol-function 'message) (lambda (format &rest args) (push (apply #'format format args) said))))
              (fate-lsp-run-command "fake.silent")
              (should (fake-wait (lambda () (cl-some (lambda (m) (string-match-p "no answer from fake" m)) said))))))
          ;; Not offered here: said at once, nothing sent.
          (should (string-match-p "no server offers the command .nope."
                                  (cadr (should-error (funcall (fate-lsp-command "nope")) :type 'user-error)))))
      (set-buffer-modified-p nil)
      (kill-buffer))))

(ert-deftest fake-adapters-reach-emacs ()
  (let ((file (concat fake-dir "x.adp")) opened)
    (write-region "one\ntwo\nTALK\n" nil file nil 'silent)
    (with-current-buffer (find-file-noselect file)
      (unwind-protect
          (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (push url opened))))
            (switch-to-buffer (current-buffer))
            (fate-lsp-mode 1)
            (should (fake-wait (lambda () (cl-find "rust-analyzer.expandMacro" (fate-lsp--commands)
                                                   :key (lambda (c) (plist-get c :id)) :test #'equal))))
            ;; Text in a buffer of its own; the command was sent point.
            (goto-char (point-min)) (forward-line 1) (forward-char 2)
            (call-interactively 'fate-lsp/rust-analyzer.expandMacro)
            (should (fake-wait (lambda () (get-buffer "*fate-lsp: m expanded*"))))
            (with-current-buffer "*fate-lsp: m expanded*"
              (should (equal (buffer-string) "fn expanded_at_1_2() {}"))
              (should buffer-read-only))
            ;; A choice, then a command line in a compilation buffer.
            (let (compiled asked)
              (cl-letf (((symbol-function 'completing-read)
                         (lambda (prompt choices &rest _) (setq asked (cons prompt choices)) (cadr choices)))
                        ((symbol-function 'compile)
                         (lambda (command &rest _) (setq compiled (list command default-directory compilation-environment)))))
                (fate-lsp-run-command "rust-analyzer.run")
                (should (fake-wait (lambda () compiled))))
              (should (equal asked '("Run: " "test at line 1" "cargo check")))
              (should (equal compiled '("cargo check" "/tmp/" nil))))
            (let (compiled)
              (cl-letf (((symbol-function 'completing-read) (lambda (_prompt choices &rest _) (car choices)))
                        ((symbol-function 'compile)
                         (lambda (command &rest _) (setq compiled (list command (car compilation-environment))))))
                (fate-lsp-run-command "rust-analyzer.run")
                (should (fake-wait (lambda () compiled))))
              (should (equal compiled '("cargo test --package p -- it\\ works --exact" "A=b"))))
            ;; A page.
            (fate-lsp-run-command "rust-analyzer.openDocs")
            (should (fake-wait (lambda () (member "https://example.invalid/doc" opened))))
            ;; A place.
            (goto-char (point-min))
            (fate-lsp-run-command "rust-analyzer.openCargoToml")
            (should (fake-wait (lambda () (= (line-number-at-pos) 2))))
            ;; What a server says about itself shows in the mode line.
            (goto-char (point-min)) (forward-line 2)
            (fate-lsp--request "hover" #'ignore :start (fate-lsp--pos (point)))
            (should (fake-wait (lambda () (assoc "lint" fate-lsp--status))))
            (should (string-match-p "LSP!" (fate-lsp--mode-line)))
            (should (string-match-p "^lint: ready, ." (get-text-property 0 'help-echo (fate-lsp--mode-line))))
            (should (fake-wait (lambda () (member "https://example.invalid/rule" opened)))))
        (when (get-buffer "*fate-lsp: m expanded*") (kill-buffer "*fate-lsp: m expanded*"))
        (kill-buffer)))))

;; The mode line shows the state in one word, the worst or least advanced first.
(ert-deftest fake-mode-line-states ()
  (with-temp-buffer
    (pcase-dolist (`(,states ,fate-lsp--progress ,fate-lsp--status ,text ,face)
                   '((() nil nil "LSP" shadow)
                     (("ready" "ready") nil nil "LSP" success)
                     (("ready" "starting") nil nil "LSP…" warning)
                     (("ready" "ready") (("s0" . "Indexing")) nil "LSP…" warning)
                     (("ready" "ready") (("s0" . "Indexing 80%") ("s1" . "Loading 42%")) nil "LSP 42%" warning)
                     (("ready" "ready") (("s0" . "Indexing 80%")) (("s1" 2 "odd")) "LSP!" warning)
                     (("ready" "ready") nil (("s1" 1 "bad")) "LSP!" error)
                     (("ready" "ready") nil (("elsewhere" 1 "bad")) "LSP" success)
                     (("ready" "exited") nil nil "LSP!" error)))
      (setq fate-lsp--info
            (list :servers (vconcat (seq-map-indexed
                                     (lambda (state i) (list :name (format "s%d" i) :state state))
                                     states))))
      (let ((shown (fate-lsp--mode-line)))
        (should (equal (string-replace "%%" "%" shown) text))
        (should (eq (get-text-property 0 'face shown) face))))))

(ert-deftest fake-roots-pinned-in-dir-locals ()
  (let ((file (concat fake-dir "sub/deep/e.fake")) (locals (concat fake-dir ".dir-locals.el"))
        (enable-local-variables :all))
    (make-directory (file-name-directory file) t)
    (write-region "text\n" nil file nil 'silent)
    (write-region "((nil . ((fate-lsp-roots . (\"sub\")) (fate-lsp-server-roots . ((\"fake\" . \"sub/deep\"))))))" nil locals nil 'silent)
    (unwind-protect
        (with-current-buffer (find-file-noselect file)
          (unwind-protect
              (progn
                (should (equal fate-lsp-roots '("sub")))
                (fate-lsp-mode 1)
                (fate-lsp-describe)
                (should (fake-wait (lambda () (get-buffer "*fate-lsp*"))))
                (with-current-buffer "*fate-lsp*"
                  (should (string-match-p (format "server fake .* root: %s " (regexp-quote (directory-file-name (file-name-directory file))))
                                          (buffer-string)))
                  (should (string-match-p "root chosen by: pinned for fake in \\.dir-locals\\.el" (buffer-string)))))
            (kill-buffer)))
      (when (get-buffer "*fate-lsp*") (kill-buffer "*fate-lsp*"))
      (delete-file locals))))

(ert-deftest fake-settings-from-files ()
  (let ((settings (concat fake-dir ".vscode/settings.json")))
    (make-directory (file-name-directory settings) t)
    (write-region "{\"demo.from\": \"file\", \"demo.kept\": true}" nil settings nil 'silent)
    (unwind-protect
        (fake-with-buffer
          (fate-lsp-describe)
          (should (fake-wait (lambda () (get-buffer "*fate-lsp*"))))
          (with-current-buffer "*fate-lsp*"
            (should (string-match-p "demo\\.kept = true   \\[.*\\.vscode/settings\\.json\\]" (buffer-string)))
            ;; Dressed: the colour of the state, a mark for each feature, headings that fold.
            (goto-char (point-min))
            (search-forward "state: ready")
            (should (eq (get-text-property (1- (point)) 'face) 'success))
            (re-search-forward "^hover +fake")
            (should (string-match-p "✓" (get-text-property (1- (point)) 'line-prefix)))
            (re-search-forward "^[a-z-]+ +no server$")
            (should (eq (get-text-property (1- (point)) 'face) 'shadow))
            (search-forward "demo.kept")
            (outline-hide-subtree)
            (should (invisible-p (point))))
          ;; Saving a settings file tells the servers.
          (let ((before (length (fake-log "workspace/didChangeConfiguration"))))
            (with-current-buffer (find-file-noselect settings)
              (erase-buffer)
              (insert "{\"demo.kept\": false}")
              (save-buffer)
              (kill-buffer))
            ;; Every running server is told, and servers left by earlier tests
            ;; have settings of their own: look for the one with the new value.
            (should (fake-wait
                     (lambda ()
                       (cl-some (lambda (sent)
                                  (eq :false (plist-get (plist-get (plist-get (plist-get sent :params) :settings) :demo) :kept)))
                                (nthcdr before (fake-log "workspace/didChangeConfiguration"))))))))
      (delete-directory (file-name-directory settings) t))))

(add-hook 'kill-emacs-hook (lambda () (delete-directory fake-dir t)))
(ert-run-tests-batch-and-exit)
