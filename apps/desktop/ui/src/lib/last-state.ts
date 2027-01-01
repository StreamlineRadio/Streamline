/**
 * What `read` gives, and what that was last once it gives nothing any more. The state of a window
 * goes before the window does when another layout takes over, and the window then shows what it had.
 */
export function orLast<State>(read: () => State | undefined): () => State | undefined {
	let last: State | undefined;
	return () => (last = read() ?? last);
}
