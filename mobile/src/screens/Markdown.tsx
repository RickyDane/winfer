import { useState, type ComponentProps, type ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import { haptic } from "../hooks";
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

// Tables, task lists, strikethrough. A single "~" stays one: agents write "~5 minutes".
const PLUGINS: ComponentProps<typeof ReactMarkdown>["remarkPlugins"] = [[remarkGfm, { singleTilde: false }]];

// react-markdown never renders raw HTML (no rehype-raw), so agent output can't inject markup.
export function Markdown({ text }: { text: string }) {
  return (
    <div className="md">
      <ReactMarkdown
        remarkPlugins={PLUGINS}
        // An image's source may be a file on the thread's machine (`Picture` fetches it from there).
        urlTransform={(url, key) => (key === "src" ? url : defaultUrlTransform(url))}
        components={{
          a: ({ href, children }) => (
            <a href={href} target="_blank" rel="noopener noreferrer">
              {children}
            </a>
          ),
          pre: ({ children }) => <Code>{children}</Code>,
          table: ({ children }) => (
            <div className="tbl">
              <table>{children}</table>
            </div>
          ),
          img: ({ src, alt = "" }) => (typeof src === "string" && src ? isWebPicture(src) ? <Picture src={src} alt={alt} /> : <Picture from={{ path: src }} alt={alt} /> : null),
        }}
      >
        {text}
      </ReactMarkdown>
    </div>
  );
}
