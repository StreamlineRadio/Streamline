/** Has the page of the app log why it ends a drag. */
import { readFileSync, writeFileSync } from 'node:fs';
const file = 'apps/desktop/ui/src/modules/page-song-drags.ts';
const say = (what: string) => `(window as any).log?.push(Math.round(performance.now()) + ' ' + ${what});`;
let code = readFileSync(file, 'utf8').replaceAll('\r\n', '\n');
const change = (from: string, to: string) => {
	if (!code.includes(from)) throw new Error(`no ${from}`);
	code = code.replace(from, to);
};
change('	#hearPointer(event: PointerEvent) {', `	#hearPointer(event: PointerEvent) {
		if (event.buttons === 0) ${say("'HEAR active=' + this.#frame.matches(':active') + ' outside=' + this.#isOutside + ' dropped=' + !!this.#droppedAt + ' drag=' + !!this.#drag")}`);
change('		this.#listening.abort();\n		this.#drag?.cancel();', `		if (this.#drag && !this.isOver) ${say("'END ' + new Error().stack?.split('\\n').slice(2, 4).join(' ')")}
		this.#listening.abort();
		this.#drag?.cancel();`);
change('	#letGo() {\n', `	#letGo() {
		if (!this.#isLetGo && this.#drag) ${say("'LET GO outside=' + this.#isOutside")}\n`);
change('		if (!pointer) return this.#letGo();\n', `		if (!pointer) return this.#letGo();
		if (this.#drag) ${say("'WATCH ' + pointer")}\n`);
writeFileSync(file, code);
