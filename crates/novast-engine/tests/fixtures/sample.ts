import { a, b } from './x';
import type { Unused } from './y';
/** helper doc */
const helper = (n: number) => n * 2;
export const run = (x: number) => {
  const y = a(x);
  return helper(y);
};
export interface Payload { messages: string[] }
export class Server extends Base {
  private port = 1;
  @dec
  handle(req: Payload): void {
    run(req.messages.length);
  }
}
export default function main() {
  new Server().handle({ messages: [] });
}
namespace NS { export function inner() { return 1; } }
