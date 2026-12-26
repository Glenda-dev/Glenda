package node

import (
	"crypto/x509"
	"encoding/hex"
	"strings"

	"glenda/services/management/system/cluster"
	"glenda/services/network/portal"
)

const suffix = ".manifest.glenda.test"

// ManifestName is an additional SAN on each administrator-issued certificate.
// The signed name binds both configuration number and canonical contents,
// without changing HELLO or putting trust material in a MEMBER request.
func ManifestName(m cluster.Manifest) string {
	hash := m.Digest()
	return hex.EncodeToString(hash[:16]) + "." + hex.EncodeToString(hash[16:]) + suffix
}
func verifyManifest(m cluster.Manifest, leaf *x509.Certificate, required bool) (bool, error) {
	name := ManifestName(m)
	found := false
	for _, san := range leaf.DNSNames {
		if !strings.HasSuffix(strings.ToLower(san), suffix) {
			continue
		}
		if san != name || found {
			return false, portal.ErrDenied
		}
		found = true
	}
	if required && !found {
		return false, portal.ErrDenied
	}
	return found, nil
}
