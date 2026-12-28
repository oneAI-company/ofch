import { Children, isValidElement, memo, useMemo, useState, type ComponentProps, type ReactNode } from "react";
import { Check, Copy, Play } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { openExternalUrl } from "../lib/api";
import { TOKEN_CLASS_MAP, tokenizeCode } from "../lib/syntaxHighlight";

const REMARK_PLUGINS: ComponentProps<typeof ReactMarkdown>["remarkPlugins"] = [
  [remarkGfm, { singleTilde: false }],
];

interface MarkdownProps {
  text: string;
  onRunCommand?: (command: string) => void;
  onCopyCode?: (code: string) => void;
}

const SHELL_LANGS = new Set(["bash", "sh", "zsh", "shell", "console", "terminal"]);
const SHELL_LINE_RE =
  /^\s*(\$\s+)?(git|gh|pytest|python3?|pip|uv|pnpm|npm|npx|yarn|node|cargo|rustc|go|make|curl|docker|kubectl|gcloud|terraform|cd|ls|cat|rg|grep|chmod|mkdir|rm|cp|mv|export|env|\.\/|PYTHONPATH=)/;

function extractText(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(extractText).join("");
  if (isValidElement<{ children?: ReactNode }>(node)) return extractText(node.props.children);
  return "";
}

function isRunnableShell(lang: string, code: string): boolean {
  const l = lang.toLowerCase();
  if (SHELL_LANGS.has(l)) return true;
  if (l) return false;
  const firstLine = code
    .split("\n")
    .map((line) => line.trim())
    .find((line) => line.length > 0 && !line.startsWith("#"));
  return Boolean(firstLine && SHELL_LINE_RE.test(firstLine));
}

function CodeBlock({
  lang,
  code,
  onRunCommand,
  onCopyCode,
}: {
  lang: string;
  code: string;
  onRunCommand?: (command: string) => void;
  onCopyCode?: (code: string) => void;
}) {
  const [copied, setCopied] = useState(false);
  const runnable = Boolean(onRunCommand && isRunnableShell(lang, code));

  const handleCopy = () => {
    const clean = code.replace(/\n$/, "");
    if (navigator.clipboard?.writeText) {
      navigator.clipboard.writeText(clean).catch(() => {});
    }
    onCopyCode?.(clean);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1600);
  };

  const handleRun = () => {
    const clean = code.replace(/\n$/, "").replace(/^\$\s+/gm, "");
    onRunCommand?.(clean);
  };

  const tokens = useMemo(() => tokenizeCode(code.replace(/\n$/, ""), lang), [code, lang]);

  return (
    <div className="code-block" data-code-block="">
      <div className="code-block-bar">
        <span className="code-block-lang">{lang || (runnable ? "shell" : "code")}</span>
        <div className="code-block-actions">
          {runnable && (
            <button
              type="button"
              className="code-act-btn is-run"
              onClick={handleRun}
              title="Run in One AI Company Desk local terminal"
            >
              <Play size={12} fill="currentColor" />
              <span>Run</span>
            </button>
          )}
          <button
            type="button"
            className="code-act-btn"
            onClick={handleCopy}
            title="Copy code block"
          >
            {copied ? <Check size={12} /> : <Copy size={12} />}
            <span>{copied ? "Copied" : "Copy"}</span>
          </button>
        </div>
      </div>
      <pre>
        <code>
          {tokens.map((tok, i) => {
            const cls = TOKEN_CLASS_MAP[tok.kind];
            return cls ? (
              <span key={i} className={cls}>
                {tok.text}
              </span>
            ) : (
              tok.text
            );
          })}
        </code>
      </pre>
    </div>
  );
}

export const Markdown = memo(function Markdown({ text, onRunCommand, onCopyCode }: MarkdownProps) {
  const components = useMemo<ComponentProps<typeof ReactMarkdown>["components"]>(
    () => ({
      a({ href, children }) {
        return (
          <a
            href={href}
            onClick={(e) => {
              e.preventDefault();
              if (href) openExternalUrl(href);
            }}
          >
            {children}
          </a>
        );
      },
      pre({ children }) {
        const first = Children.toArray(children)[0];
        let lang = "";
        let code = extractText(children);
        if (isValidElement<{ className?: string; children?: ReactNode }>(first)) {
          const cls = String(first.props.className || "");
          const m = cls.match(/language-([a-zA-Z0-9_-]+)/);
          if (m) lang = m[1];
          code = extractText(first.props.children);
        }
        return (
          <CodeBlock
            lang={lang}
            code={code}
            onRunCommand={onRunCommand}
            onCopyCode={onCopyCode}
          />
        );
      },
    }),
    [onRunCommand, onCopyCode],
  );

  return (
    <div className="md-prose">
      <ReactMarkdown remarkPlugins={REMARK_PLUGINS} components={components}>
        {text}
      </ReactMarkdown>
    </div>
  );
});
