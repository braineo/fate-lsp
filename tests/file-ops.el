;;; file-ops.el --- workspace edits with file operations, no server needed  -*- lexical-binding: t -*-

;; usage: emacs -Q --batch -L . -l tests/file-ops.el

(require 'fate-lsp-mode)
(require 'ert)

(ert-deftest fate-lsp-file-operations-in-order ()
  (let* ((dir (file-name-as-directory (make-temp-file "fate-lsp-ops" t)))
         (a (concat dir "sub/a.txt")) (b (concat dir "b.txt")) (old (concat dir "old.txt"))
         (delete-by-moving-to-trash nil))
    (unwind-protect
        (progn
          (write-region "old\n" nil old nil 'silent)
          (cl-letf (((symbol-function 'y-or-n-p) (lambda (&rest _) t)))
            (fate-lsp--apply-edit
             `(:changes ((:op "create" :path ,a)
                         (:path ,a :edits ((:start (0 0) :end (0 0) :text "one\n")
                                           (:start (0 0) :end (0 0) :text "two\n")))
                         (:op "rename" :from ,a :path ,b)
                         (:op "delete" :path ,old)))))
          (should-not (file-exists-p a))
          (should-not (file-exists-p old))
          ;; The edited buffer followed the rename and keeps both inserts, in order.
          (with-current-buffer (get-file-buffer b)
            (should (equal (buffer-string) "one\ntwo\n"))
            (set-buffer-modified-p nil)
            (kill-buffer))
          ;; Existing files are kept unless the server asked to overwrite.
          (write-region "keep" nil b nil 'silent)
          (fate-lsp--apply-edit `(:changes ((:op "create" :path ,b :lenient t))))
          (should (equal (with-temp-buffer (insert-file-contents b) (buffer-string)) "keep"))
          ;; A declined delete stops the edit and removes nothing.
          (cl-letf (((symbol-function 'y-or-n-p) (lambda (&rest _) nil)))
            (should-error (fate-lsp--apply-edit `(:changes ((:op "delete" :path ,b))))))
          (should (file-exists-p b))
          (should-error (fate-lsp--apply-edit `(:changes ((:op "delete" :path ,(concat dir "missing"))))))
          (fate-lsp--apply-edit `(:changes ((:op "delete" :path ,(concat dir "missing") :lenient t)))))
      (delete-directory dir t))))

(ert-deftest fate-lsp-text-edits-do-not-disturb-each-other ()
  (with-temp-buffer
    (insert "abc def ghi\n")
    (fate-lsp--apply-text-edits
     '((:start (0 4) :end (0 4) :text "X")          ; insert before "def"
       (:start (0 4) :end (0 7) :text "DEF")        ; replace "def"
       (:start (0 0) :end (0 0) :text "1")          ; two inserts at one place
       (:start (0 0) :end (0 0) :text "2")
       (:start (0 8) :end (0 11) :text "")))        ; delete "ghi"
    (should (equal (buffer-string) "12abc XDEF \n"))))

(ert-deftest fate-lsp-documentation-is-shown-without-its-markup ()
  (skip-unless (and (treesit-language-available-p 'markdown)
                    (treesit-language-available-p 'markdown-inline)))
  (let ((shown (fate-lsp--render-markdown
                "```rust\nfn area(&self) -> u32\n```\n\nReplaces **first** `N` matches. See [docs](https://x.y).\n")))
    (should (equal (substring-no-properties shown)
                   "fn area(&self) -> u32\n\nReplaces first N matches. See docs."))
    ;; The code is coloured as the language it is in.
    (should (eq (get-text-property 0 'face shown) 'font-lock-keyword-face))))

(ert-run-tests-batch-and-exit)
