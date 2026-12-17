import { defineConfig, themePreset } from "@once-ui-system/core/config";

const ops = themePreset("ops", {
  style: {
    solid: "color",
  },
});

export const { style, dataStyle } = defineConfig({
  style: ops.style,
  dataStyle: ops.dataStyle,
});
