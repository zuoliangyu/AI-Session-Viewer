// 官网不用 PostCSS 插件。放一个空配置，阻止 Vite 向上读到仓库根目录给应用用的
// postcss.config.js（依赖 tailwindcss，CI 中只安装 website 依赖时会找不到）。
export default {
  plugins: {},
};
