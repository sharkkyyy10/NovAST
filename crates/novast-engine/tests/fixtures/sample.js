import { util } from './util.js';
export function main(argv) {
  if (argv.length) {
    const local = 1;
    return util(local);
  }
}
export const handler = async (event) => {
  return main(event.args);
};
class Store {
  get(key) {
    return this.map[key];
  }
}
