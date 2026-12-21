ALTER TABLE `jobs` ADD `created_by` text;--> statement-breakpoint
ALTER TABLE `profiles` ADD `invited_by` text;--> statement-breakpoint
-- Jobs from before this migration were all created by their client.
UPDATE `jobs` SET `created_by` = `client_id` WHERE `created_by` IS NULL;
