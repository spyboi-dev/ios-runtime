/* TestKit2: the leaf framework. TestKit depends on it, so
 * loading the fixture exercises dependency load order and
 * a two-level bind from TestKit into this image. */
int testkit2_value(void) {
    return 40;
}
