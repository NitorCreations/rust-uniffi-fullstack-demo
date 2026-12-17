import { expect, test } from "bun:test";

import { withLineFeeds, withoutSourceMap } from "./vendor-leaflet";

test("vendored scripts lose their source map comment", () => {
    expect(withoutSourceMap("code();\n//# sourceMappingURL=leaflet.js.map")).toBe("code();\n");
    expect(withoutSourceMap("code();\n")).toBe("code();\n");
});

test("vendored files use LF line endings", () => {
    expect(withLineFeeds("a {\r\n\tb: c;\r\n}\r\n")).toBe("a {\n\tb: c;\n}\n");
});
