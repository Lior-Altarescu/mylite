CREATE TABLE inventory (id INT PRIMARY KEY);
--> statement-breakpoint
ALTER TABLE inventory ADD qty INT NOT NULL DEFAULT 5;
