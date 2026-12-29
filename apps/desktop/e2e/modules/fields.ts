/** The web UI of a module with text fields, for `text-undo.e2e.ts`. */

export function mount(element: HTMLElement): void {
	element.append(
		Object.assign(document.createElement('input'), { id: 'text' }),
		Object.assign(document.createElement('input'), { id: 'number', type: 'number' }),
		Object.assign(document.createElement('input'), { id: 'password', type: 'password' }),
		Object.assign(document.createElement('textarea'), { id: 'area' }),
		Object.assign(document.createElement('div'), { id: 'rich', contentEditable: 'true' })
	);
}
