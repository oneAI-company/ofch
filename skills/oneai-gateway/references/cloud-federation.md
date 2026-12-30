# Cloud Federation & Upstream Provider Vault Setup

Use this reference only when the customer has **not** yet connected their upstream LLM provider in `https://ofch.oneai.company/admin` → **Billing & Vault** and wants help running the cloud setup commands.

> **Always confirm before mutating cloud IAM:** Show the exact `gcloud` or `aws` commands with the customer's project/account/org ID substituted and wait for explicit approval before executing them.

All federation commands below bind One AI Company Cloud's OIDC issuer (`https://ofch.oneai.company`, overridable for VPC Enterprise) strictly to the customer's verified tenant subject `org:<ORG_ID>`, preventing cross-tenant access.

The customer can also copy their pre-filled commands directly from `https://ofch.oneai.company/admin` → **Billing & Vault** (the exact `org_id` is pre-populated there).

---

## 1. Google Cloud Vertex AI — Keyless Workload Identity Federation (Recommended)

Eliminates static service account JSON keys and works even when `constraints/iam.disableServiceAccountKeyCreation` is enforced.

Ask the user for:
- `PROJECT_ID`: their GCP project ID (with Vertex AI billing enabled)
- `ORG_ID`: their One AI Company organization ID (shown in Billing & Vault)

```bash
export PROJECT_ID="<YOUR_GCP_PROJECT_ID>"
export ORG_ID="<YOUR_ONEAI_ORG_ID>"
export ISSUER_URL="https://ofch.oneai.company"
export PROJECT_NUMBER=$(gcloud projects describe "$PROJECT_ID" --format="value(projectNumber)")

# 0. Enable Vertex AI API if not already enabled
gcloud services enable aiplatform.googleapis.com --project="$PROJECT_ID"

# 1. Create a Workload Identity Pool & OIDC Provider locked to your One AI Company org
gcloud iam workload-identity-pools create oneai-pool \
  --project="$PROJECT_ID" --location="global" \
  --display-name="One AI Company"

gcloud iam workload-identity-pools providers create-oidc oneai-provider \
  --project="$PROJECT_ID" --location="global" \
  --workload-identity-pool="oneai-pool" \
  --display-name="One AI Company OIDC" \
  --issuer-uri="$ISSUER_URL" \
  --attribute-mapping="google.subject=assertion.sub" \
  --attribute-condition="assertion.sub == \"org:${ORG_ID}\""

# 2. Grant Vertex AI User directly to this org's federated identity (no SA key needed)
gcloud projects add-iam-policy-binding "$PROJECT_ID" \
  --member="principal://iam.googleapis.com/projects/$PROJECT_NUMBER/locations/global/workloadIdentityPools/oneai-pool/subject/org:${ORG_ID}" \
  --role="roles/aiplatform.user"

# 3. Print the WIF Provider path to paste into One AI Company Admin -> Billing & Vault
echo "projects/$PROJECT_NUMBER/locations/global/workloadIdentityPools/oneai-pool/providers/oneai-provider"
```

### Final Step in Admin Console
1. Open `https://ofch.oneai.company/admin` → **Billing & Vault** → **Vertex AI (WIF)**.
2. Enter the GCP **Project ID**, preferred **Location** (e.g., `global`, `europe-west1`, `us-central1`), and the printed **WIF Provider path**.
3. Save and click **Test connection** to verify short-lived token exchange.
4. For strict EU data residency, enable `strict_vertex_region` so requests never fall back to `global`.

---

## 2. Google Cloud Vertex AI — Service Account JSON (Fallback Only)

Use only if the customer specifically prefers a static Service Account key over WIF (note: fails if the GCP org enforces `iam.disableServiceAccountKeyCreation`).

```bash
export PROJECT_ID="<YOUR_GCP_PROJECT_ID>"
gcloud services enable aiplatform.googleapis.com --project="$PROJECT_ID"
gcloud iam service-accounts create oneai-gateway --project="$PROJECT_ID"
gcloud projects add-iam-policy-binding "$PROJECT_ID" \
  --member="serviceAccount:oneai-gateway@${PROJECT_ID}.iam.gserviceaccount.com" \
  --role="roles/aiplatform.user" --condition=None
gcloud iam service-accounts keys create oneai-key.json \
  --iam-account="oneai-gateway@${PROJECT_ID}.iam.gserviceaccount.com"
```

After the customer pastes `oneai-key.json` into **Billing & Vault → Vertex AI** and saves, **delete `oneai-key.json` from local disk immediately** (`rm -f oneai-key.json`).

---

## 3. AWS Bedrock — Keyless IAM OIDC Federation (Recommended)

Eliminates static AWS IAM access keys by exchanging short-lived OIDC JWTs via `sts:AssumeRoleWithWebIdentity`.

Ask the user for:
- `ORG_ID`: their One AI Company organization ID
- `AWS_REGION`: e.g., `us-east-1`, `eu-central-1`
- Confirm their active AWS account via `aws sts get-caller-identity --query Account --output text`.

```bash
export ORG_ID="<YOUR_ONEAI_ORG_ID>"
export ISSUER_URL="https://ofch.oneai.company"
export ISSUER_HOST="ofch.oneai.company"
export AWS_ACCOUNT_ID=$(aws sts get-caller-identity --query Account --output text)

# 1. Register One AI Company Gateway as an AWS IAM OIDC Identity Provider (once per AWS account)
aws iam create-open-id-connect-provider \
  --url "$ISSUER_URL" \
  --client-id-list "sts.amazonaws.com"

# 2. Create an IAM Role locked to org:<ORG_ID>
cat <<EOF > /tmp/oneai-trust-policy.json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": {
        "Federated": "arn:aws:iam::${AWS_ACCOUNT_ID}:oidc-provider/${ISSUER_HOST}"
      },
      "Action": "sts:AssumeRoleWithWebIdentity",
      "Condition": {
        "StringEquals": {
          "${ISSUER_HOST}:aud": "sts.amazonaws.com",
          "${ISSUER_HOST}:sub": "org:${ORG_ID}"
        }
      }
    }
  ]
}
EOF

aws iam create-role \
  --role-name OneAICompanyBedrockRole \
  --assume-role-policy-document file:///tmp/oneai-trust-policy.json

cat <<'EOF' > /tmp/oneai-bedrock-policy.json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": [
        "bedrock:InvokeModel",
        "bedrock:InvokeModelWithResponseStream"
      ],
      "Resource": "*"
    }
  ]
}
EOF

aws iam put-role-policy \
  --role-name OneAICompanyBedrockRole \
  --policy-name OneAIBedrockInvoke \
  --policy-document file:///tmp/oneai-bedrock-policy.json

rm -f /tmp/oneai-trust-policy.json /tmp/oneai-bedrock-policy.json

# 3. Print the Role ARN to paste into One AI Company Admin -> Billing & Vault
aws iam get-role --role-name OneAICompanyBedrockRole --query 'Role.Arn' --output text
```

### Final Step in Admin Console
1. Open `https://ofch.oneai.company/admin` → **Billing & Vault** → **AWS Bedrock (OIDC)**.
2. Paste the printed **Role ARN**, set **Region** (e.g. `us-east-1`), keep Audience = `sts.amazonaws.com`, save, and click **Test connection**.

---

## 4. Direct API Keys & LiteLLM Upstream

For **Anthropic**, **OpenAI**, or **Google Gemini AI Studio**:
- Paste the provider API key once in `https://ofch.oneai.company/admin` → **Billing & Vault** (stored encrypted in GCP Secret Manager; raw provider keys never live on developer laptops or app servers).

For an existing **LiteLLM Proxy** upstream:
- Create a scoped LiteLLM virtual key (`sk-...`) for One AI Company and leave **Headroom compression disabled** on that key so LiteLLM does not rewrite byte-pinned prompt prefixes.
- Enter the LiteLLM proxy base URL (public HTTPS, or private VPC on Enterprise) and virtual key in **Billing & Vault → LiteLLM**, then click **Test connection**.
