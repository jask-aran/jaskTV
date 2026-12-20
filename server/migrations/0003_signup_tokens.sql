-- Email-verified sign-up: a one-time token (hash only) proving control of the address, consumed at registration.
CREATE TABLE signup_tokens (
  email TEXT PRIMARY KEY,
  token_hash TEXT NOT NULL,
  expires_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL
);
