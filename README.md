# NEWS24 Rust backend — Phase 2: Authentication

## Setup (Windows PowerShell)
```powershell
docker compose up -d postgres
Copy-Item .env.example .env
```
Edit `.env`: replace `JWT_SECRET` with a unique random value of at least 32 characters.

Start the API:
```powershell
cargo run
```
In a second PowerShell window, create the first Main Admin:
```powershell
cargo run --bin create_admin
```
Enter username, display name and a password of at least 12 characters. Password entry is hidden. The database enforces one Main Admin account.

## Postman
Set environment variable `base_url` to `http://127.0.0.1:8080`.

Login: POST `{{base_url}}/api/auth/login`
```json
{"username":"your-admin-username","password":"your-admin-password"}
```
Save response `access_token` as `admin_token`.

Current user: GET `{{base_url}}/api/auth/me`, header `Authorization: Bearer {{admin_token}}`.

Change password: POST `{{base_url}}/api/auth/change-password`, same Authorization header:
```json
{"current_password":"your-current-password","new_password":"a-new-password-with-12-or-more-characters"}
```

## Endpoints
- GET `/`
- GET `/api/health`
- POST `/api/auth/login`
- POST `/api/auth/change-password`
- GET `/api/auth/me`

## Security scope
Passwords use Argon2 hashes. JWTs expire after 8 hours. Login returns generic invalid-credential errors. This phase does not yet implement editor creation, role-protected article endpoints, rate limiting, server-side token revocation or production deployment controls. For this stateless JWT prototype, logout means deleting the token in the client. Use HTTPS in production and never commit `.env`.

Run `cargo check` locally and verify with Postman. The source package has not been compiled in this environment.


# Phase 3: Main Admin editor-account management

This phase adds:
- `POST /api/admin/editors` — Main Admin creates an editor account.
- `GET /api/admin/editors` — Main Admin lists editor accounts.
- `PATCH /api/admin/editors/{id}/status` — Main Admin activates/deactivates an editor.
- One-time generated temporary password returned only in the create response.
- Argon2 password hash stored in PostgreSQL; plaintext temporary password is not stored.
- `must_change_password = TRUE` for newly created editors.
- Audit log entries for editor creation and status changes.
- Admin authorization checks the current user record in PostgreSQL, not only the JWT role claim.

## Postman environment

Set:
- `base_url` = `http://127.0.0.1:8081`
- `admin_token` = token received from Main Admin login

For each request below, select **Authorization → Bearer Token** and use `{{admin_token}}`, or add header `Authorization: Bearer {{admin_token}}`.

### 1. Create editor

POST `{{base_url}}/api/admin/editors`

Body → raw → JSON:
```json
{
  "username": "reporter01",
  "display_name": "News Reporter",
  "email": "reporter01@example.com"
}
```

Expected: HTTP `201 Created`. Copy the `temporary_password` from the response and deliver it privately to the intended editor. It is not retrievable later from the database.

### 2. List editors

GET `{{base_url}}/api/admin/editors`

Expected: HTTP `200 OK` with editor account records. Password hashes and temporary passwords are never included.

### 3. Deactivate an editor

PATCH `{{base_url}}/api/admin/editors/{EDITOR_UUID}/status`

Body:
```json
{
  "is_active": false
}
```

### 4. Reactivate an editor

Use the same request with:
```json
{
  "is_active": true
}
```

### 5. Verify first-login password-change requirement

POST `{{base_url}}/api/auth/login` using the created editor's username and temporary password.

Expected login response includes:
```json
{
  "must_change_password": true
}
```

Then POST `{{base_url}}/api/auth/change-password` using the editor's bearer token:
```json
{
  "current_password": "THE_TEMPORARY_PASSWORD",
  "new_password": "choose-a-new-password-12"
}
```

The endpoint returns a replacement access token with `must_change_password` false. Store that replacement token for subsequent editor API requests.

## Expected authorization checks

- Calling `/api/admin/editors` without a token should return `401`.
- Calling it with an editor token should return `403`.
- Calling it with a Main Admin token should return `200`.
- Duplicate username/email should return `409`.
- New editor accounts are active and are forced to change their temporary password.

## Notes

The API server uses the `PORT` environment variable. Because port 8080 produced Windows socket error 10013 on this workstation, start the server with PowerShell:
```powershell
$env:PORT = "8081"
cargo run --bin news24-backend
```

The source code has been prepared but not compiled or run in this environment. Run `cargo check` on the Windows development machine before using these endpoints. No new database migration is required for this phase; it uses the existing `users` and `audit_logs` tables from migration `0001_initial_schema.sql`.


# Phase 4: Article management and public article API

This phase builds on the Phase 3 Main Admin/editor authentication and account management.
No database migration is required: it uses the existing `articles` and `audit_logs` tables.

## Start on this Windows development machine

Port 8080 previously failed to bind on the developer's Windows machine, while 8081 was verified available. In the same PowerShell window where the API is started:

```powershell
$env:PORT = "8081"
cargo check
cargo run --bin news24-backend
```

Keep `.env` unchanged; the PowerShell `PORT` variable overrides it for this terminal session only.

## Article API endpoints

All authenticated requests use `Authorization: Bearer <access_token>`.
Only authenticated, active users who have completed any required first-login password change can use these endpoints.

### Editor and article author endpoints

- `POST /api/articles/` — create a draft (editor or Main Admin)
- `PUT /api/articles/{id}` — update a draft owned by the editor; Main Admin can update non-archived articles
- `POST /api/articles/{id}/image` — upload a featured image to a draft (editor owner or Main Admin)
- `POST /api/articles/{id}/publish` — publish an owned editor draft; Main Admin may publish any draft
- `GET /api/editor/articles` — list the authenticated editor's own articles

### Main Admin endpoints

- `GET /api/admin/articles/` — list all articles with author and publisher names/usernames
- `PATCH /api/admin/articles/{id}/archive` — archive an article

The Main Admin can also use `PUT /api/articles/{id}` and `POST /api/articles/{id}/publish` to edit and publish any non-archived draft, with `published_by` set to the Main Admin account when publishing.

### Public endpoints

- `GET /api/public/articles` — list published articles only
- `GET /api/public/articles?q=keyword` — search published headlines and summaries
- `GET /api/public/articles?category=Kenya&limit=20` — filter published stories
- `GET /api/public/articles/{slug}` — open one full published story
- `GET /api/public/categories` — list categories represented in published stories
- `/uploads/images/...` — uploaded JPEG, PNG and WebP images are served from the uploads directory

## Create article request

POST `{{base_url}}/api/articles/` with an editor or Main Admin bearer token:

```json
{
  "headline": "Example NEWS24 headline goes here",
  "summary": "A short introduction to the story.",
  "category": "Kenya",
  "body": {
    "type": "doc",
    "content": [
      { "type": "paragraph", "content": [
        { "type": "text", "text": "The full report begins here." }
      ] }
    ]
  },
  "is_breaking": false
}
```

The `body` field accepts JSON and is stored as JSON text in the existing `articles.body` column. This format is compatible with the structure returned by Tiptap's `editor.getJSON()`.

## Upload a featured image

POST `{{base_url}}/api/articles/{{article_id}}/image`

In Postman select **Body → form-data** and create a key named `image`, change its type from Text to **File**, and select a JPEG, PNG, or WebP image. Maximum size is 5 MB. The server checks file signatures and MIME type; it does not trust the filename extension. SVG is deliberately not accepted.

The API stores the file below `uploads/images` using a generated filename and returns a public path such as `/uploads/images/<generated-id>.jpg`.

## Publish a draft

POST `{{base_url}}/api/articles/{{article_id}}/publish` with the author's token (or Main Admin token). The API sets:
- `status = published`
- `published_by` to the account that performed the publish action
- `published_at` to the server's current timestamp

The original `author_id` remains unchanged. The Main Admin list includes both the original author and the publishing user, including their display names and usernames.

## Roles and rules

- Editors can create drafts, list their own articles, edit their own drafts, upload an image to their own draft, and publish their own drafts.
- Editors cannot edit another editor's article, access the Main Admin article list, or archive articles.
- Main Admin can list all stories, including author/publisher attribution, edit non-archived stories, publish any draft, and archive stories.
- Public endpoints return published stories only. Drafts and archived stories are not exposed publicly.
- Create, update, image upload, publish and archive actions are written to `audit_logs`.
- Headline length is 5–240 characters; summary is limited to 500 characters; body JSON is limited to 500,000 serialized characters.
- Allowed categories are World, Africa, Kenya, Business, Technology, Sports, Science and Entertainment.

## Postman checks

Import `postman/NEWS24_Phase4_Articles.postman_collection.json`. Set collection/environment variables as follows:
- `base_url`: `http://127.0.0.1:8081`
- `admin_token`: access token returned by Main Admin login
- `editor_token`: access token returned by editor login after changing the temporary password

Recommended order:
1. Login Main Admin and editor (the collection's login requests have placeholders to replace).
2. Create an article with editor token; save returned `id` and `slug` as `article_id` and `article_slug`.
3. List editor articles.
4. Upload an image if available.
5. Publish with the editor token.
6. Get public articles and open the article by slug.
7. List all articles as Main Admin and verify `author_name` and `publisher_name`.
8. Try the Main Admin list using editor token; it must return `403 Forbidden`.
9. Archive a story as Main Admin and verify it no longer appears publicly.

## Verification status

The source bundle has been prepared from the previous Phase 3 project and reviewed for route wiring and API intent. Rust/Cargo are not installed in this artifact-building environment, so the code has **not** been compiled or integration-tested here. Run `cargo check` on the Windows development machine and resolve any compiler diagnostics before testing the requests. Do not treat the project as production-ready until authentication rate limiting, robust session/token revocation, moderation workflows, backups, HTTPS, storage cleanup, and deployment hardening are added.
#   n e w s 2 4 - b a c k e n d  
 