FROM node:22.24.0-alpine AS builder

WORKDIR /app

COPY apps/frontend/package.json .
RUN npm install

COPY apps/frontend/ .
RUN npm run build

FROM node:22.24.0-alpine AS runner

WORKDIR /app

COPY --from=builder /app/.next ./.next
COPY --from=builder /app/node_modules ./node_modules
COPY --from=builder /app/package.json .

EXPOSE 3000
CMD ["node_modules/.bin/next", "start", "-p", "3000"]
