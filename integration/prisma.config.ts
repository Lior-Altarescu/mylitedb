import { defineConfig } from "prisma/config";

export default defineConfig({
  schema: "schema.prisma",
  migrations: { path: "deploy/migrations" },
  datasource: { url: process.env.DATABASE_URL },
});
