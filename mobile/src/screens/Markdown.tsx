import { useContext, useMemo, useState, type ComponentProps, type ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import { haptic } from "../hooks";
import { FileLinks, codeTarget, fileTarget, fixDestinations } from "../ui/fileLinks";
import { Picture } from "../ui/Picture";
import { isWebPicture } from "../ui/pictures";
import { Icon } from "./common";

function textOf(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (node && typeof node === "object" && "props" in node) return textOf((node.props as { children?: ReactNode }).children);
  return "";
}

/** "language-ts" on the inner <code>, else "code". */
function lang(node: ReactNode): string {
  const child = Array.isArray(node) ? node[0] : node;
  const cls = child && typeof child === "object" && "props" in child ? (child.props as { className?: string }).className : undefined;
  return cls?.match(/language-(\w+)/)?.[1] ?? "code";
}

function Code({ children }: { children?: ReactNode }) {
  const [done, setDone] = useState(false);
  return (
    <div className="code">
      <div className="code-head">
        <span>{lang(children)}</span>
        <button
        className="code-copy"
        data-done={done}
        onClick={() => {
          void navigator.clipboard?.writeText(textOf(children).replace(/\n$/, "")).then(() => {
            haptic(6);
            setDone(true);
            setTimeout(() => setDone(false), 1400);
          });
        }}
      >
          <Icon name={done ? "check" : "copy"} size={12} /> {done ? "Copied" : "Copy"}
        </button>
      </div>
      <pre>{children}</pre>
    </div>
  );
}

/** A link: a file on the thread's machine opens in the phone's file viewer, the web in a new tab. */
function Anchor({ href, path, children }: { href?: string; path?: string; children?: ReactNode }) {
  const files = useContext(FileLinks);
  const file = path ?? (files && href ? fileTarget(href, files.beside) : null);
  // Nothing inside a link is a link again (`[`a.pdf`](a.pdf)`).
  const inner = <FileLinks value={null}>{children}</FileLinks>;
  if (files && file)
    return (
      <a
        href={`#${files.route(file)}`}
        onClick={(e) => {
          haptic(5);
          if (!files.open) return;
          e.preventDefault();
          files.open(file);
        }}
      >
        {inner}
      </a>
    );
  return (
    <a href={href && defaultUrlTransform(href)} target="_blank" rel="noopener noreferrer">
      {inner}
    </a>
  );
}

function InlineCode({ className, children }: { className?: string; children?: ReactNode }) {
  const files = useContext(FileLinks);
  const code = <code className={className}>{children}</code>;
  const path = files && !className ? codeTarget(textOf(children), files.beside) : null;
  return path ? <Anchor path={path}>{code}</Anchor> : code;
}

// Tables, task lists, strikethrough. A single "~" stays one: agents write "~5 minutes".
const PLUGINS: ComponentProps<typeof ReactMarkdown>["remarkPlugins"] = [[remarkGfm, { singleTilde: false }]];

// react-markdown never renders raw HTML (no rehype-raw), so agent output can't inject markup.
export function Markdown({ text }: { text: string }) {
  const source = useMemo(() => fixDestinations(text), [text]);
  return (
    <div className="md">
      <ReactMarkdown
        remarkPlugins={PLUGINS}
        // Sources and links may be files on the thread's machine; `Anchor` makes the other links safe.
        urlTransform={(url, key) => (key === "src" || key === "href" ? url : defaultUrlTransform(url))}
        components={{
          a: ({ href, children }) => <Anchor href={href}>{children}</Anchor>,
          code: ({ className, children }) => <InlineCode className={className}>{children}</InlineCode>,
          pre: ({ children }) => <Code>{children}</Code>,
          table: ({ children }) => (
            <div className="tbl">
              <table>{children}</table>
            </div>
          ),
          img: ({ src, alt = "" }) => (typeof src === "string" && src ? isWebPicture(src) ? <Picture src={src} alt={alt} /> : <Picture from={{ path: src }} alt={alt} /> : null),
        }}
      >
        {source}
      </ReactMarkdown>
    </div>
  );
}
