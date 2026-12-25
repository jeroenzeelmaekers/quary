CREATE USER quary_cert REQUIRE SUBJECT '/CN=quary_cert';
GRANT SELECT ON quary.* TO quary_cert;
