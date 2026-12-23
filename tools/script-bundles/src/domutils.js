// domutils 4 no longer re-exports these domhandler helpers, but cheerio-select and css-select still
// call them on it. build.sh aliases "domutils" to this file, hence the path to the real package.
export * from "../node_modules/domutils/dist/index.js";
export { hasChildren, isCDATA, isComment, isDocument, isTag, isText } from "domhandler";
